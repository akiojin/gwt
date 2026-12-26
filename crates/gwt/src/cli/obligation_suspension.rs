//! When the same outage keeps an obligation from being settled
//! (hooks-redesign-gate-triage FR-019, FR-020).
//!
//! An issue update or a PR edit that a prompt asked for holds Stop until its
//! operation succeeds. While GitHub does not answer, the agent cannot do that,
//! so the third failure in a row with one fingerprint suspends the obligation:
//! Stop warns about it and no longer waits for it. The obligation itself stays
//! open, so completion and Ready refuse as before, and settling it, a new
//! request, another cause or another execution generation ends the suspension.
//!
//! Implementation and verification obligations are evidence and are never
//! suspended. Neither is anything whose record cannot be trusted.

use std::{io, path::Path};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    action_obligation::{self, ObligationKind},
    execution_state, trusted_store,
};

const FILE: &str = "obligation-suspension.json";
const MIRROR: &str = ".gwt/skill-state/obligation-suspension.json";
/// The failure in a row that suspends.
const LIMIT: u32 = 3;

/// Failures in a row of the operations that settle one kind of obligation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SoftFailure {
    pub kind: ObligationKind,
    pub operation: String,
    pub cause: String,
    /// Operation, cause, target, open obligations and execution generation.
    fingerprint: String,
    /// The part of the fingerprint that can change without another failure.
    state: String,
    pub count: u32,
    pub last_failed_at: UtcTimestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Ledger {
    session_id: String,
    failures: Vec<SoftFailure>,
    content_hash: String,
}

fn digest(parts: &[&str]) -> String {
    format!("{:x}", Sha256::digest(parts.join("\0").as_bytes()))
}

fn content_hash(ledger: &Ledger) -> String {
    let mut canonical = ledger.clone();
    canonical.content_hash.clear();
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical).unwrap_or_default())
    )
}

/// The failures of `session`. A record that is missing, foreign, unreadable or
/// edited counts for nothing, so nothing is suspended because of it.
fn load(worktree: &Path, session: &str) -> Ledger {
    let ledger = trusted_store::read(worktree, FILE)
        .ok()
        .flatten()
        .or_else(|| {
            (!trusted_store::under_trusted_management(worktree))
                .then(|| std::fs::read_to_string(worktree.join(MIRROR)).ok())
                .flatten()
        })
        .and_then(|text| serde_json::from_str::<Ledger>(&text).ok())
        .filter(|ledger| {
            ledger.session_id == session && ledger.content_hash == content_hash(ledger)
        });
    ledger.unwrap_or_else(|| Ledger {
        session_id: session.to_owned(),
        ..Ledger::default()
    })
}

fn save(worktree: &Path, ledger: &mut Ledger) -> io::Result<()> {
    ledger.content_hash = content_hash(ledger);
    trusted_store::write_with_mirror(
        worktree,
        FILE,
        &worktree.join(MIRROR),
        &serde_json::to_vec_pretty(ledger)?,
    )
}

/// What the obligation stands on now: the prompts that opened it and the
/// execution generation. `None` when nothing of that kind is open, or when the
/// execution record cannot be trusted.
fn state_of(worktree: &Path, session: &str, kind: ObligationKind) -> Option<String> {
    let obligations = action_obligation::load(worktree).ok().flatten()?;
    if obligations.session_id != session || !action_obligation::integrity_ok(&obligations) {
        return None;
    }
    let mut parts: Vec<String> = obligations
        .obligations
        .iter()
        .filter(|entry| entry.settled.is_none() && entry.kind == kind)
        .map(|entry| format!("{} {}", entry.prompt_digest, entry.created_at.to_rfc3339()))
        .collect();
    if parts.is_empty() {
        return None;
    }
    match execution_state::load(worktree) {
        Ok(None) => {}
        Ok(Some(record)) if execution_state::integrity_ok(&record) => parts.push(format!(
            "{} #{} {} {} {}",
            record.owner_kind.as_str(),
            record.owner_number,
            record.launched_at.to_rfc3339(),
            record.recoveries.len(),
            record.transfers.len(),
        )),
        _ => return None,
    }
    Some(digest(
        &parts.iter().map(String::as_str).collect::<Vec<_>>(),
    ))
}

/// The obligation an operation settles, when that obligation may be suspended.
fn settles(operation: &str) -> Option<ObligationKind> {
    match operation {
        "issue.comment" | "issue.spec.edit" => Some(ObligationKind::IssueUpdate),
        "pr.create" | "pr.edit" => Some(ObligationKind::Pr),
        _ => None,
    }
}

/// `gh` reports everything it refuses the same way, so only what it says about
/// the connection counts as an outage.
fn is_outage(payload: &Value) -> bool {
    let code = payload["error_code"].as_str().unwrap_or_default();
    if payload["error_category"] != "external" {
        return false;
    }
    if code != "EXTERNAL_NETWORK" {
        return true;
    }
    let message = payload["error"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    [
        "error sending request",
        "error connecting",
        "could not resolve",
        "connection",
        "network is unreachable",
        "timed out",
        "timeout",
        "tls handshake",
        "http 429",
        "http 5",
        "rate limit",
    ]
    .iter()
    .any(|sign| message.contains(sign))
}

/// Count the failure of `operation` and say in its answer how far it is.
/// Bookkeeping only: it never changes what the operation answers otherwise.
pub(crate) fn note_failure(
    worktree: &Path,
    session: Option<&str>,
    operation: &str,
    target: &str,
    payload: &mut Value,
) {
    let Some(kind) = settles(operation) else {
        return;
    };
    let Some(session) = session.map(str::trim).filter(|id| !id.is_empty()) else {
        return;
    };
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let Some(state) = state_of(&worktree, session, kind) else {
        return;
    };
    // What cannot be repaired by waiting is over at once.
    let structural = payload["refusal"]["governance"]["cause"] == "structural_governance";
    let counts = structural || is_outage(payload);
    let cause = payload["error_code"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let recorded = trusted_store::with_write_lease(&worktree, || {
        let mut ledger = load(&worktree, session);
        let before = ledger
            .failures
            .iter()
            .position(|failure| failure.kind == kind)
            .map(|index| ledger.failures.remove(index));
        if !counts {
            // The operation got through and failed for another reason.
            if before.is_some() {
                save(&worktree, &mut ledger)?;
            }
            return Ok(None);
        }
        let fingerprint = digest(&[operation, &cause, target, &state]);
        let failure = SoftFailure {
            count: if structural {
                LIMIT
            } else {
                before
                    .filter(|failure| failure.fingerprint == fingerprint)
                    .map_or(1, |failure| failure.count.saturating_add(1))
            },
            kind,
            operation: operation.to_owned(),
            cause: cause.clone(),
            fingerprint,
            state: state.clone(),
            last_failed_at: UtcTimestamp::now(),
        };
        ledger.failures.push(failure.clone());
        save(&worktree, &mut ledger)?;
        Ok(Some(failure))
    });
    match recorded {
        Ok(Some(failure)) => {
            payload["soft_failure"] = serde_json::json!({
                "obligation": kind.as_str(),
                "count": failure.count,
                "limit": LIMIT,
                "suspended": failure.count >= LIMIT,
            });
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "obligation failure could not be counted"),
    }
}

/// The open obligations Stop does not wait for now, and what kept them open.
pub(crate) fn suspended(
    worktree: &Path,
    session: &str,
    open: &[ObligationKind],
) -> Vec<SoftFailure> {
    load(worktree, session)
        .failures
        .into_iter()
        .filter(|failure| {
            failure.count >= LIMIT
                && open.contains(&failure.kind)
                && state_of(worktree, session, failure.kind).as_deref() == Some(&failure.state)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SESSION: &str = "sess-1";

    struct Fixture {
        _env: gwt_core::test_support::EnvLockGuard,
        _home: gwt_core::test_support::ScopedGwtHome,
        _home_dir: tempfile::TempDir,
        dir: tempfile::TempDir,
    }

    fn fixture(prompt: &str) -> Fixture {
        let env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home_dir = tempfile::tempdir().unwrap();
        let home = gwt_core::test_support::ScopedGwtHome::set(home_dir.path());
        let dir = tempfile::tempdir().unwrap();
        trusted_store::init_git_repo_with_origin(dir.path());
        action_obligation::mark_from_prompt(dir.path(), SESSION, prompt).unwrap();
        Fixture {
            _env: env,
            _home: home,
            _home_dir: home_dir,
            dir,
        }
    }

    impl Fixture {
        fn fail(&self, operation: &str, target: &str, category: &str, code: &str) -> Value {
            let mut payload = json!({
                "error_category": category, "error_code": code, "error": "error sending request",
            });
            note_failure(
                self.dir.path(),
                Some(SESSION),
                operation,
                target,
                &mut payload,
            );
            payload["soft_failure"].clone()
        }

        fn outage(&self) -> Value {
            self.fail("issue.comment", "1", "external", "EXTERNAL_NETWORK")
        }

        fn suspended(&self) -> Vec<ObligationKind> {
            let open = action_obligation::open_kinds(self.dir.path(), SESSION);
            suspended(self.dir.path(), SESSION, &open)
                .into_iter()
                .map(|failure| failure.kind)
                .collect()
        }
    }

    const COMMENT: &str = "Issue #1 にコメントを追加して";

    #[test]
    fn the_third_same_outage_suspends_the_obligation_and_leaves_it_open() {
        let at = fixture(COMMENT);
        assert_eq!(at.outage()["count"], 1);
        assert_eq!(at.outage()["suspended"], false);
        assert!(at.suspended().is_empty());
        assert_eq!(
            at.outage(),
            json!({"obligation": "issue_update", "count": 3, "limit": 3, "suspended": true})
        );
        assert_eq!(at.suspended(), vec![ObligationKind::IssueUpdate]);
        assert!(
            action_obligation::open_obligation_refusal(at.dir.path(), SESSION, &[]).is_some(),
            "completion and Ready still wait for it"
        );

        // A new request is one the agent has not tried yet.
        action_obligation::mark_from_prompt(
            at.dir.path(),
            SESSION,
            "Issue #2 にコメントを追加して",
        )
        .unwrap();
        assert!(at.suspended().is_empty());
    }

    #[test]
    fn another_cause_or_target_starts_the_count_again() {
        let at = fixture(COMMENT);
        at.outage();
        at.outage();
        assert_eq!(
            at.fail("issue.comment", "1", "external", "EXTERNAL_TIMEOUT")["count"],
            1
        );
        at.outage();
        at.outage();
        assert_eq!(
            at.fail("issue.comment", "2", "external", "EXTERNAL_NETWORK")["count"],
            1
        );
        at.outage();
        at.outage();
        // An answer from GitHub, even a refusal, ends the outage.
        assert!(at
            .fail("issue.comment", "1", "permission", "PERMISSION_DENIED")
            .is_null());
        assert_eq!(at.outage()["count"], 1);
        assert!(at.suspended().is_empty());
    }

    #[test]
    fn a_settled_obligation_needs_three_new_failures() {
        let at = fixture(COMMENT);
        for _ in 0..3 {
            at.outage();
        }
        action_obligation::settle_kinds_best_effort(
            at.dir.path(),
            SESSION,
            &[ObligationKind::IssueUpdate],
            "issue.comment",
        );
        assert!(at.suspended().is_empty());
        action_obligation::mark_from_prompt(at.dir.path(), SESSION, COMMENT).unwrap();
        assert!(at.suspended().is_empty());
        assert_eq!(at.outage()["count"], 1);
    }

    #[test]
    fn evidence_refusals_of_gh_and_edited_records_suspend_nothing() {
        let at = fixture("テストを実行して");
        for _ in 0..3 {
            assert!(at
                .fail("verify.run", "", "external", "EXTERNAL_TIMEOUT")
                .is_null());
        }
        assert!(at.suspended().is_empty());
        drop(at);

        let at = fixture("PR を作成して");
        for _ in 0..3 {
            let mut refused = json!({
                "error_category": "external", "error_code": "EXTERNAL_NETWORK",
                "error": "pull request create failed: No commits between develop and work/1",
            });
            note_failure(at.dir.path(), Some(SESSION), "pr.create", "", &mut refused);
            assert!(refused["soft_failure"].is_null(), "{refused}");
            at.fail("pr.ready", "1", "external", "EXTERNAL_TIMEOUT");
        }
        assert!(at.suspended().is_empty(), "Ready is protected");
        for _ in 0..3 {
            at.fail("pr.create", "", "external", "EXTERNAL_TIMEOUT");
        }
        assert_eq!(at.suspended(), vec![ObligationKind::Pr]);
        let path = trusted_store::trusted_dir_for_worktree(at.dir.path())
            .unwrap()
            .join(FILE);
        let edited = std::fs::read_to_string(&path)
            .unwrap()
            .replace("EXTERNAL_TIMEOUT", "EXTERNAL_NETWORK");
        std::fs::write(&path, edited).unwrap();
        assert!(
            at.suspended().is_empty(),
            "an edited record counts for nothing"
        );
    }

    #[test]
    fn a_structural_failure_suspends_at_once() {
        let at = fixture(COMMENT);
        let mut payload = json!({
            "error_category": "permission", "error_code": "PERMISSION_AUTHORITY",
            "refusal": {"governance": {"cause": "structural_governance"}},
        });
        note_failure(
            at.dir.path(),
            Some(SESSION),
            "issue.comment",
            "1",
            &mut payload,
        );
        assert_eq!(payload["soft_failure"]["suspended"], true);
        assert_eq!(at.suspended(), vec![ObligationKind::IssueUpdate]);
    }
}
