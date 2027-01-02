//! Project-local receipts for PM-authorized merged evidence reviews.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_RECEIPTS: usize = 64;
const MAX_RETIRED: usize = 4_096;
const MAX_ACTIVE_BYTES: usize = 128 * 1024;
const MAX_BYTES: u64 = 512 * 1024;
const LIFETIME_SECONDS: i64 = 15 * 60;

// github-identity-separation FR-023. GitHub's comment id identifies the
// submitted evidence. A locally authorized operation supplies the PM identity.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct ReviewTarget {
    pub repository: String,
    pub issue_number: u64,
    pub pr_number: u64,
    pub reviewed_sha: String,
    pub evidence_revision: String,
    pub pm_session: String,
}

impl ReviewTarget {
    fn evidence_key(&self) -> String {
        evidence_key(&self.repository, self.issue_number, &self.reviewed_sha, &self.evidence_revision)
    }
}

/// The scheduler permanently rejects the same evidence for one Issue and
/// source revision once a verdict exists, even if the PR number later changes.
/// Authorization still requires equality of the full ReviewTarget.
pub(crate) fn evidence_key(
    repository: &str,
    issue_number: u64,
    reviewed_sha: &str,
    evidence_revision: &str,
) -> String {
    let target = serde_json::to_vec(&(
        repository.to_ascii_lowercase(),
        issue_number,
        reviewed_sha,
        evidence_revision,
    ))
        .expect("evidence identity serializes");
    hex::encode(Sha256::digest(target))
}

#[derive(Default, Deserialize, Serialize)]
struct Receipts {
    active: Vec<Receipt>,
    retired: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_checkpoint: Option<HistoryCheckpoint>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct HistoryCheckpoint {
    through: u64,
    fingerprint: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReceiptFile {
    Current(Receipts),
    Legacy(Vec<Receipt>),
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    target: ReviewTarget,
    submission: Submission,
    recorded_at: i64,
}

#[derive(Deserialize, Serialize)]
enum Submission {
    Pending,
    Published(u64),
}

impl Receipt {
    fn current_at(&self, now: i64) -> bool {
        self.recorded_at <= now && self.recorded_at > now.saturating_sub(LIFETIME_SECONDS)
    }
}

pub(crate) fn path(root: &Path) -> PathBuf {
    crate::scheduler_prefs_path_for_repo_path(root).with_file_name("merged-evidence-grants.json")
}

fn read(path: &Path) -> io::Result<Receipts> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Receipts::default()),
        Err(error) => return Err(error),
    };
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(
            "merged evidence grant store exceeds its limit",
        ));
    }
    let mut receipts = match serde_json::from_slice(&data).map_err(io::Error::other)? {
        ReceiptFile::Current(receipts) => receipts,
        ReceiptFile::Legacy(active) => Receipts { active, ..Receipts::default() },
    };
    if receipts.active.len() > MAX_RECEIPTS || receipts.retired.len() > MAX_RETIRED {
        return Err(io::Error::other("the merged evidence receipt store exceeds its record limit"));
    }
    for receipt in &mut receipts.active {
        receipt.target.repository.make_ascii_lowercase();
    }
    Ok(receipts)
}

#[derive(Default)]
pub(crate) struct ReviewHistory {
    pub decided: BTreeMap<u64, String>,
    pub oldest_pending: Option<u64>,
    pub settled: bool,
}

impl ReviewHistory {
    fn checkpoint(&self, through: u64) -> HistoryCheckpoint {
        let mut digest = Sha256::new();
        for (comment, evidence) in self.decided.range(..=through) {
            digest.update(comment.to_be_bytes());
            digest.update(evidence.as_bytes());
        }
        HistoryCheckpoint { through, fingerprint: hex::encode(digest.finalize()) }
    }
}

pub(crate) fn publish(
    path: &Path,
    mut target: ReviewTarget,
    now: i64,
    read_review_history: impl FnOnce() -> io::Result<ReviewHistory>,
    submit: impl FnOnce() -> io::Result<u64>,
) -> io::Result<u64> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("grant path has no parent"))?;
    fs::create_dir_all(parent)?;
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &path.with_extension("lock"),
        "merged_evidence_grant",
    )?;
    let mut receipts = read(path)?;
    // Read history after the grant lock so an earlier caller cannot miss a
    // verdict which another caller already used to retire a replay barrier.
    let history = read_review_history()?;
    if receipts.history_checkpoint.as_ref().is_some_and(|checkpoint| {
        !history.settled || history.checkpoint(checkpoint.through) != *checkpoint
    }) {
        return Err(io::Error::other(
            "the committed merged evidence verdict history no longer matches its replay checkpoint",
        ));
    }
    target.repository.make_ascii_lowercase();
    let evidence_key = target.evidence_key();
    if history.decided.values().any(|key| key == &evidence_key) {
        return Err(io::Error::other("the merged evidence already has an independent verdict"));
    }
    if receipts.retired.contains(&evidence_key) {
        return Err(io::Error::other("the merged evidence was already submitted or its outcome is unknown"));
    }
    if let Some(receipt) = receipts.active.iter().find(|receipt| receipt.target.evidence_key() == evidence_key) {
        return match receipt.submission {
            Submission::Published(comment_id)
                if receipt.target == target && receipt.current_at(now) =>
            {
                Ok(comment_id)
            }
            Submission::Published(_) => Err(io::Error::other(
                "this evidence was already published and its grant is no longer valid for the caller",
            )),
            Submission::Pending => Err(io::Error::other(
                "the previous merged evidence comment submission has no confirmed outcome",
            )),
        };
    }
    // A durable terminal verdict supplies the replay barrier for an expired
    // receipt. Include only the prefix preceding any possibly earlier verdict.
    let expired_at = now.saturating_sub(LIFETIME_SECONDS);
    let oldest_grant = receipts.active.iter().filter_map(|receipt| match receipt.submission {
        Submission::Published(comment_id) if receipt.recorded_at > expired_at => Some(comment_id),
        _ => None,
    }).min();
    let before = history.oldest_pending.into_iter().chain(oldest_grant).min();
    let mut through = receipts.history_checkpoint.as_ref().map_or(0, |saved| saved.through);
    let mut evidence_is_covered = |key: &str| {
        if !history.settled {
            return false;
        }
        let proof = history.decided.iter().find(|(id, decided)| {
            before.is_none_or(|before| **id < before) && decided.as_str() == key
        });
        if let Some((&comment_id, _)) = proof {
            through = through.max(comment_id);
        }
        proof.is_some()
    };
    receipts.retired.retain(|key| !evidence_is_covered(key));
    // With only one free replay slot, moving the larger record recovers more
    // of the active file's byte budget regardless of the on-disk row order.
    receipts.active.sort_by_cached_key(|receipt| {
        Reverse(serde_json::to_vec(receipt).expect("receipt serializes").len())
    });
    receipts.active.retain(|receipt| {
        if receipt.recorded_at > expired_at {
            return true;
        }
        let key = receipt.target.evidence_key();
        if evidence_is_covered(&key) {
            return false;
        }
        if receipts.retired.len() == MAX_RETIRED {
            return true;
        }
        // An expired attempt whose result is unknown still blocks a new POST.
        receipts.retired.insert(key);
        false
    });
    if through > 0 {
        receipts.history_checkpoint = Some(history.checkpoint(through));
    }
    if receipts.active.len() >= MAX_RECEIPTS {
        return Err(io::Error::other(
            "the merged evidence receipt store is full; no more attempts can be retired safely",
        ));
    }
    let index = receipts.active.len();
    receipts.active.push(Receipt {
        target,
        submission: Submission::Published(u64::MAX),
        recorded_at: now,
    });
    // Make sure the larger final representation fits before writing anything.
    encode(&receipts)?;
    receipts.active[index].submission = Submission::Pending;
    gwt_config::atomic::write_atomic(path, &encode(&receipts)?).map_err(io::Error::other)?;

    let comment_id = submit()?;
    if comment_id == 0 {
        return Err(io::Error::other(
            "the submitted comment has no valid identity",
        ));
    }
    receipts.active[index].submission = Submission::Published(comment_id);
    let data = encode(&receipts)?;
    gwt_config::atomic::write_atomic(path, &data).map_err(|error| {
        io::Error::other(format!(
            "comment {comment_id} was published but its local grant was not saved: {error}"
        ))
    })?;
    Ok(comment_id)
}

fn encode(receipts: &Receipts) -> io::Result<String> {
    if serde_json::to_vec(&receipts.active).map_err(io::Error::other)?.len() > MAX_ACTIVE_BYTES {
        return Err(io::Error::other("the active merged evidence receipt store exceeds its byte limit"));
    }
    let data = serde_json::to_string(receipts).map_err(io::Error::other)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(
            "merged evidence grant store exceeds its limit",
        ));
    }
    Ok(data)
}

pub(crate) fn confirms(path: &Path, target: &ReviewTarget, comment_id: u64, now: i64) -> bool {
    let mut target = target.clone();
    target.repository.make_ascii_lowercase();
    comment_id > 0
        && read(path).is_ok_and(|receipts| {
            receipts.active.into_iter().any(|receipt| {
                matches!(receipt.submission, Submission::Published(id) if id == comment_id)
                    && receipt.target == target
                    && receipt.current_at(now)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish_without_verdicts(
        path: &Path,
        target: ReviewTarget,
        now: i64,
        submit: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<u64> {
        publish(path, target, now, || Ok(ReviewHistory::default()), submit)
    }

    #[test]
    fn only_a_current_local_receipt_for_the_exact_review_authorizes_its_comment() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("grants.json");
        let target = ReviewTarget {
            repository: "example/project".to_string(),
            issue_number: 42,
            pr_number: 43,
            reviewed_sha: "a".repeat(40),
            evidence_revision: "comment:32".to_string(),
            pm_session: "pm-fixture-session".to_string(),
        };
        assert!(!confirms(&path, &target, 17, 100));
        assert_eq!(publish_without_verdicts(&path, target.clone(), 100, || Ok(17)).unwrap(), 17);
        assert_eq!(
            publish_without_verdicts(&path, target.clone(), 101, || panic!(
                "duplicate public comment"
            ))
            .unwrap(),
            17
        );
        assert!(confirms(&path, &target, 17, 101));
        assert!(!confirms(&path, &target, 18, 101));
        let other_pm = ReviewTarget {
            pm_session: "other-pm".into(),
            ..target.clone()
        };
        assert!(publish_without_verdicts(&path, other_pm, 101, || panic!("a new PM caused a duplicate comment")).is_err());
        assert!(!confirms(&path, &target, 17, 100 + LIFETIME_SECONDS));
        assert!(publish_without_verdicts(&path, target.clone(), 100 + LIFETIME_SECONDS, || panic!(
            "expired published receipt caused a second comment"
        )).is_err());
        for different in [
            ReviewTarget {
                pm_session: "other-pm".into(),
                ..target.clone()
            },
            ReviewTarget {
                repository: "other/project".into(),
                ..target.clone()
            },
            ReviewTarget {
                issue_number: 99,
                ..target.clone()
            },
            ReviewTarget {
                pr_number: 99,
                ..target.clone()
            },
            ReviewTarget {
                reviewed_sha: "b".repeat(40),
                ..target.clone()
            },
            ReviewTarget {
                evidence_revision: "comment:33".into(),
                ..target.clone()
            },
        ] {
            assert!(!confirms(&path, &different, 17, 101));
        }

        let pending = directory.path().join("pending.json");
        let refused = publish_without_verdicts(&pending, target.clone(), 100, || {
            Err(io::Error::other("lost reply"))
        });
        assert!(refused.is_err());
        assert!(!confirms(&pending, &target, 17, 101));
        assert!(publish_without_verdicts(&pending, target.clone(), 101, || panic!(
            "uncertain reply was resent"
        ))
        .is_err());
        assert!(publish_without_verdicts(&pending, target, 100 + LIFETIME_SECONDS, || panic!(
            "expired pending receipt caused a second comment"
        )).is_err());
    }
    #[test]
    fn a_full_table_retires_old_receipts_without_reauthorizing_or_republishing_them() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("grants.json");
        let base = ReviewTarget {
            repository: "example/project".into(),
            issue_number: 42,
            pr_number: 43,
            reviewed_sha: "a".repeat(40),
            evidence_revision: "comment:1".into(),
            pm_session: "fixture-pm".into(),
        };
        let revisions: Vec<_> = (1..=MAX_RECEIPTS).map(|index| Receipt {
            target: ReviewTarget {
                evidence_revision: format!("comment:{index}"),
                ..base.clone()
            },
            submission: if index == 2 { Submission::Pending } else { Submission::Published(index as u64) },
            recorded_at: 100,
        }).collect();
        fs::write(&path, serde_json::to_vec(&revisions).unwrap()).unwrap();
        let now = 100 + LIFETIME_SECONDS;
        let fresh = ReviewTarget { evidence_revision: "comment:1000".into(), ..base.clone() };
        assert_eq!(publish_without_verdicts(&path, fresh.clone(), now, || Ok(1000)).unwrap(), 1000);
        assert!(confirms(&path, &fresh, 1000, now));
        for old in revisions {
            assert!(!confirms(&path, &old.target, 1, now - 1));
            assert!(publish_without_verdicts(&path, old.target, now, || panic!("a retired receipt was resent")).is_err());
        }
    }


    #[test]
    fn a_legacy_pending_receipt_recognizes_the_canonical_repository() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("grants.json");
        let target = ReviewTarget {
            repository: "Example/Project".into(),
            issue_number: 42,
            pr_number: 43,
            reviewed_sha: "a".repeat(40),
            evidence_revision: "comment:1".into(),
            pm_session: "fixture-pm".into(),
        };
        let legacy = vec![Receipt {
            target: target.clone(),
            submission: Submission::Pending,
            recorded_at: 100,
        }];
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let same = ReviewTarget { repository: "example/project".into(), ..target.clone() };
        let other = ReviewTarget { repository: "other/project".into(), ..target };
        assert!(publish_without_verdicts(&path, same, 101, || {
            panic!("a different spelling allowed a pending receipt to be resent")
        }).is_err());
        assert_eq!(publish_without_verdicts(&path, other, 101, || Ok(11)).unwrap(), 11);
    }

    #[test]
    fn losing_the_authoritative_history_after_retirement_refuses_republication() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("grants.json");
        let old = ReviewTarget {
            repository: "example/project".into(),
            issue_number: 42,
            pr_number: 43,
            reviewed_sha: "a".repeat(40),
            evidence_revision: "comment:1".into(),
            pm_session: "fixture-pm".into(),
        };
        let fresh = ReviewTarget { evidence_revision: "comment:2".into(), ..old.clone() };
        assert_eq!(publish_without_verdicts(&path, old.clone(), 100, || Ok(10)).unwrap(), 10);
        let verdict = || Ok(ReviewHistory {
            decided: BTreeMap::from([(10, old.evidence_key())]),
            settled: true,
            ..ReviewHistory::default()
        });
        let now = 100 + LIFETIME_SECONDS;
        assert_eq!(publish(&path, fresh, now, verdict, || Ok(11)).unwrap(), 11);

        let saved = fs::read(&path).unwrap();
        assert!(publish_without_verdicts(&path, old.clone(), now, || {
            panic!("the authoritative history survived neither restart nor rollback")
        }).is_err());
        assert_eq!(fs::read(&path).unwrap(), saved);
    }
    #[test]
    fn a_full_replay_table_recovers_only_with_confirmed_verdicts() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("grants.json");
        let target = |index| ReviewTarget {
            repository: "example/project".into(),
            issue_number: 42,
            pr_number: 43,
            reviewed_sha: "a".repeat(40),
            evidence_revision: format!("comment:{index}"),
            pm_session: "fixture-pm".into(),
        };
        let last_old = MAX_RETIRED + MAX_RECEIPTS;
        let verdict_path = directory.path().join("verdicts.json");
        let proof = BTreeMap::from([(1, target(1).evidence_key())]);
        fs::write(&verdict_path, serde_json::to_vec(&proof).unwrap()).unwrap();
        let verdicts = |settled| {
            let verdict_path = &verdict_path;
            move || Ok(ReviewHistory {
                decided: serde_json::from_slice(&fs::read(verdict_path)?).map_err(io::Error::other)?,
                settled,
                ..ReviewHistory::default()
            })
        };
        let now = 100 + LIFETIME_SECONDS;

        for fill in [None, Some(false), Some(true)] {
            let retired = (1..=MAX_RETIRED).map(|index| target(index).evidence_key()).collect();
            let pending = |target| Receipt {
                target,
                submission: Submission::Pending,
                recorded_at: 100,
            };
            let active: Vec<_> = if let Some(larger_first) = fill {
                let mut large = target(last_old);
                large.pm_session.clear();
                let empty = serde_json::to_vec(&vec![pending(target(last_old - 1)), pending(large.clone())]).unwrap();
                large.pm_session = "p".repeat(MAX_ACTIVE_BYTES - empty.len());
                let mut entries = vec![pending(target(last_old - 1)), pending(large)];
                if larger_first {
                    entries.reverse();
                }
                entries
            } else {
                (MAX_RETIRED + 1..=last_old).map(|index| pending(target(index))).collect()
            };
            let saved = encode(&Receipts { active, retired, ..Receipts::default() }).unwrap();
            fs::write(&path, &saved).unwrap();
            let fresh = target(last_old + 1);

            assert!(publish_without_verdicts(&path, fresh.clone(), now, || {
                panic!("unproved table was changed")
            }).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), saved);

            // A readable but unconfirmed registry generation is insufficient
            // to retire a receipt. Keep all evidence and refuse the write.
            assert!(publish(&path, fresh.clone(), now, verdicts(false), || {
                panic!("an unconfirmed generation was used as a replay barrier")
            }).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), saved);

            // Each invocation reloads the durable verdict proof and the receipts.
            assert_eq!(publish(&path, fresh.clone(), now, verdicts(true), || Ok(7000)).unwrap(), 7000);
            assert!(confirms(&path, &fresh, 7000, now));
            assert!(!read(&path).unwrap().retired.contains(&target(1).evidence_key()));

            let mut prior = target(1);
            prior.pr_number = 44;
            assert!(publish(&path, prior, now, verdicts(true), || {
                panic!("evidence with a confirmed verdict was resent")
            }).is_err());
            assert!(publish(&path, target(2), now, verdicts(true), || {
                panic!("another published receipt was resent")
            }).is_err());
            assert!(publish(&path, target(last_old), now, verdicts(true), || {
                panic!("uncertain evidence was resent")
            }).is_err());
        }
    }
}
