//! Limits gwt itself detected, kept per pool account (Issue #7841 T-301).
//!
//! A provider's own limit notice on an agent's screen is the one limit signal
//! gwt has for every tool, including those with no official usage source. The
//! runtime that saw the notice records it here under the account the session
//! ran on; the usage poller attaches the latest one to that account's row, so
//! the Accounts screen shows when the account last hit its limit and when it
//! said access returns.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::types::{LimitObservation, ProviderUsage, UsageProvider};

/// The latest limit observed for one pool account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLimit {
    pub provider: UsageProvider,
    pub account_id: String,
    #[serde(flatten)]
    pub observation: LimitObservation,
}

/// The entries stay raw, so one that another gwt version wrote survives a
/// write by this one.
#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredAccountLimits {
    #[serde(default)]
    accounts: Vec<serde_json::Value>,
}

/// One file per host: accounts are the host's, not any project's.
pub fn account_limits_path() -> PathBuf {
    crate::paths::gwt_home()
        .join("usage")
        .join("account-limits.json")
}

/// The recorded limits. A missing or unreadable file records nothing.
pub fn read_account_limits(path: &Path) -> Vec<AccountLimit> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<StoredAccountLimits>(&bytes).ok())
        .unwrap_or_default()
        .accounts
        .into_iter()
        .filter_map(|account| serde_json::from_value(account).ok())
        .collect()
}

/// Keep `limit` as the account's latest observation. An older observation
/// never replaces a newer one, and a notice that does not say until when leaves
/// the time an earlier one gave, while that is ahead. Every project on the host writes this file, so
/// the read and the write share one lock.
pub fn record_account_limit(path: &Path, mut limit: AccountLimit) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    crate::operation_deadline::lock_exclusive(&lock)?;
    let mut stored: StoredAccountLimits = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            // Keep the damaged record for a look. The next notice of each
            // account fills the new one.
            tracing::warn!(path = %path.display(), %error, "account limit record is damaged; starting a new one");
            let _ = fs::rename(path, path.with_extension("json.damaged"));
            StoredAccountLimits::default()
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => StoredAccountLimits::default(),
        Err(error) => return Err(error),
    };
    let recorded = stored.accounts.iter_mut().find_map(|account| {
        let recorded: AccountLimit = serde_json::from_value(account.clone()).ok()?;
        (recorded.provider == limit.provider && recorded.account_id == limit.account_id)
            .then_some((account, recorded))
    });
    if limit.observation.resets_at.is_none() {
        limit.observation.resets_at = recorded
            .as_ref()
            .filter(|(_, recorded)| recorded.observation.series == limit.observation.series)
            .and_then(|(_, recorded)| recorded.observation.resets_at)
            .filter(|reset| *reset > limit.observation.detected_at);
    }
    let entry = serde_json::to_value(&limit)?;
    match recorded {
        Some((_, recorded))
            if recorded.observation.detected_at >= limit.observation.detected_at =>
        {
            return Ok(())
        }
        Some((account, _)) => *account = entry,
        None => stored.accounts.push(entry),
    }
    crate::atomic_file::write_atomic(path, &serde_json::to_vec(&stored)?)
}

/// Attach each account's latest recorded limit to its usage row.
pub fn attach_account_limits(rows: &mut [ProviderUsage], limits: &[AccountLimit]) {
    for row in rows {
        row.last_limit = limits
            .iter()
            .find(|limit| limit.provider == row.provider && limit.account_id == row.pool_account())
            .map(|limit| limit.observation.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::UsageState;

    fn limit(provider: UsageProvider, account_id: &str, detected: &str) -> AccountLimit {
        AccountLimit {
            provider,
            account_id: account_id.to_string(),
            observation: LimitObservation {
                detected_at: detected.parse().unwrap(),
                resets_at: Some("2026-11-24T06:00:00Z".parse().unwrap()),
                series: None,
            },
        }
    }

    #[test]
    fn the_latest_limit_of_each_account_is_kept_and_attached_to_its_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage").join("account-limits.json");
        assert!(read_account_limits(&path).is_empty());

        let first = limit(
            UsageProvider::ClaudeCode,
            "claude-2",
            "2026-11-24T01:00:00Z",
        );
        let later = limit(
            UsageProvider::ClaudeCode,
            "claude-2",
            "2026-11-24T02:00:00Z",
        );
        record_account_limit(&path, first.clone()).unwrap();
        record_account_limit(&path, later.clone()).unwrap();
        record_account_limit(&path, first).unwrap();
        let other = limit(UsageProvider::GrokBuild, "grok", "2026-11-24T03:00:00Z");
        record_account_limit(&path, other.clone()).unwrap();
        assert_eq!(read_account_limits(&path), [later.clone(), other.clone()]);

        let mut rows = [
            ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::NoData),
            ProviderUsage {
                pool_account_id: Some("claude-2".into()),
                ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::NoData)
            },
            ProviderUsage::degraded(
                UsageProvider::GrokBuild,
                UsageState::Unknown {
                    reason: "no official usage source".into(),
                },
            ),
        ];
        attach_account_limits(&mut rows, &read_account_limits(&path));
        assert_eq!(rows[0].last_limit, None, "the default account hit no limit");
        assert_eq!(rows[1].last_limit, Some(later.observation));
        assert_eq!(rows[2].last_limit, Some(other.observation));
    }

    /// Without that time the account counted as one with room, and the next agent
    /// started on it only to be refused.
    #[test]
    fn a_notice_without_a_time_leaves_the_time_that_is_still_ahead() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account-limits.json");
        let seen = |detected: &str, timed: bool| {
            let mut limit = limit(UsageProvider::ClaudeCode, "claude", detected);
            if !timed {
                limit.observation.resets_at = None;
            }
            record_account_limit(&path, limit).unwrap();
            let [kept] = &read_account_limits(&path)[..] else {
                panic!("one record of one account");
            };
            assert_eq!(kept.observation.detected_at, detected.parse().unwrap());
            kept.observation.resets_at
        };
        let reset = Some("2026-11-24T06:00:00Z".parse().unwrap());
        assert_eq!(seen("2026-11-24T01:00:00Z", false), None);
        assert_eq!(seen("2026-11-24T02:00:00Z", true), reset);
        assert_eq!(seen("2026-11-24T02:00:05Z", false), reset);
        assert_eq!(seen("2026-11-24T06:00:01Z", false), None, "it has passed");
    }

    #[test]
    fn an_unreadable_file_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account-limits.json");
        fs::write(&path, "not json").unwrap();
        assert!(read_account_limits(&path).is_empty());
    }

    /// Two projects that see a limit at the same time both keep it, and an
    /// entry of another gwt version stays in the file.
    #[test]
    fn a_write_keeps_what_other_writers_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account-limits.json");
        let foreign = r#"{"accounts":[{"provider":"some_later_tool","account_id":"x"}]}"#;
        fs::write(&path, foreign).unwrap();
        std::thread::scope(|scope| {
            for project in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    let account = format!("claude-{project}");
                    let limit = limit(UsageProvider::ClaudeCode, &account, "2026-11-24T01:00:00Z");
                    record_account_limit(path, limit).unwrap();
                });
            }
        });
        assert_eq!(read_account_limits(&path).len(), 8);
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("some_later_tool"));
    }

    #[test]
    fn a_damaged_record_is_kept_aside_and_an_unreadable_one_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account-limits.json");
        let limit = limit(UsageProvider::GrokBuild, "grok", "2026-11-24T03:00:00Z");
        fs::write(&path, "not json").unwrap();
        record_account_limit(&path, limit.clone()).unwrap();
        assert_eq!(read_account_limits(&path), std::slice::from_ref(&limit));
        let kept = fs::read_to_string(dir.path().join("account-limits.json.damaged"));
        assert_eq!(kept.unwrap(), "not json");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(record_account_limit(&path, limit).is_err());
        assert!(path.is_dir());
    }
}
