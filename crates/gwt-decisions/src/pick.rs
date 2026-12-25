use std::collections::{BTreeMap, BTreeSet};

use crate::{Issue, Moment, Phase, Work};

/// One Issue in the queue, with what else decides whether it may start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate<'a> {
    pub issue: Issue,
    pub work: &'a Work,
    /// The Issues that the PM wrote down as having to be done first.
    pub after: &'a [Issue],
    /// Anything else that holds this one back, in words for the PM.
    pub held: Option<&'a str>,
}

/// Why an Issue in the queue does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Held(String),
    /// These are not done yet, or nothing is known about them.
    After(Vec<Issue>),
    NotBefore(Moment),
    /// It waits for someone's decision, or it is running already.
    NotQueued,
    /// Everything else is fine.
    NoRoom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub issue: Issue,
    /// Issues that were queued before this one and could not start (FR-003).
    pub overtook: Vec<Issue>,
}

/// Chooses what starts now: from the front of the queue, whatever may start.
/// The order of the queue itself never changes. `done` are the Issues that
/// their owner declared done; an Issue that is not in it holds others back
/// (FR-004, FR-005).
pub fn pick(
    queue: &[Candidate],
    done: &BTreeSet<Issue>,
    room: usize,
    now: Moment,
) -> (Vec<Picked>, Vec<(Issue, Vec<Why>)>) {
    let mut picked = Vec::new();
    let mut waiting = Vec::new();
    for candidate in queue {
        let mut why = Vec::new();
        if let Some(held) = candidate.held {
            why.push(Why::Held(held.to_owned()));
        }
        let first: Vec<Issue> = candidate
            .after
            .iter()
            .copied()
            .filter(|issue| !done.contains(issue) && *issue != candidate.issue)
            .collect();
        if !first.is_empty() {
            why.push(Why::After(first));
        }
        match candidate.work.may_start(now) {
            Ok(()) => {}
            Err(Some(at)) => why.push(Why::NotBefore(at)),
            Err(None) => why.push(Why::NotQueued),
        }
        if why.is_empty() && picked.len() == room {
            why.push(Why::NoRoom);
        }
        if why.is_empty() {
            let overtook = waiting
                .iter()
                .filter(|(_, why): &&(Issue, Vec<Why>)| !why.contains(&Why::NotQueued))
                .map(|(issue, _)| *issue)
                .collect();
            picked.push(Picked {
                issue: candidate.issue,
                overtook,
            });
        } else {
            waiting.push((candidate.issue, why));
        }
    }
    (picked, waiting)
}

/// Everything that waits for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartWait {
    pub reason: String,
    /// When the first of them is tried again.
    pub at: Moment,
    pub issues: Vec<Issue>,
}

/// The start waits as they are shown: one per account, however many Issues
/// wait for it (FR-045).
pub fn start_waits<'a>(
    queue: impl IntoIterator<Item = (Issue, &'a Work)>,
) -> BTreeMap<String, StartWait> {
    let mut waits: BTreeMap<String, StartWait> = BTreeMap::new();
    for (issue, work) in queue {
        let Phase::StartWait { refusal, at, .. } = work.phase() else {
            continue;
        };
        waits
            .entry(refusal.account.clone())
            .and_modify(|wait| {
                wait.issues.push(issue);
                if *at < wait.at {
                    wait.at = *at;
                    wait.reason.clone_from(&refusal.reason);
                }
            })
            .or_insert_with(|| StartWait {
                reason: refusal.reason.clone(),
                at: *at,
                issues: vec![issue],
            });
    }
    waits
}
