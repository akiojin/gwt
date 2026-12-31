//! A PM that waits because its provider's quota is used up.
//!
//! The execution owner says so in the window's status detail. Home shows it as
//! what it is, with the time the PM goes on, instead of a PM that is silent.

use gwt_core::timestamp::UtcTimestamp;
use serde::Serialize;

pub(crate) const RESUMING_ELSEWHERE: &str = "Resuming with another account";
pub(crate) const WAITING_TO_RESUME: &str = "Waiting to resume (";
pub(crate) const ACCOUNT_RESETS_AT: &str = "Waiting to resume (account resets at";
pub(crate) const ACCOUNT_RESET_UNKNOWN: &str = "Waiting to resume (account reset time unknown)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmLimit {
    /// `None`: the provider did not say when.
    pub returns_at: Option<UtcTimestamp>,
}

/// Read the detail of a waiting window.
pub fn from_status_detail(detail: &str) -> Option<PmLimit> {
    let time = |text: &str| {
        text.split([' ', ')'])
            .find(|word| !word.is_empty())
            .and_then(UtcTimestamp::parse_rfc3339)
    };
    if detail == ACCOUNT_RESET_UNKNOWN {
        return Some(PmLimit { returns_at: None });
    }
    if let Some(rest) = detail.strip_prefix(ACCOUNT_RESETS_AT) {
        return Some(PmLimit {
            returns_at: time(rest),
        });
    }
    // `describe_provider_limit_notice`
    let (_, rest) = detail.split_once(" usage limit reached \u{2014} ")?;
    Some(PmLimit {
        returns_at: rest.strip_prefix("resumes after ").and_then(time),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::usage::{describe_provider_limit_notice, ProviderLimitNotice, UsageProvider};

    #[test]
    fn both_ways_a_pm_waits_for_its_quota_are_read_back() {
        let at = UtcTimestamp::parse_rfc3339("2026-12-24T15:00:00Z").unwrap();
        let waits = Some(PmLimit {
            returns_at: Some(at),
        });
        let account = format!("{ACCOUNT_RESETS_AT} {})", at.to_rfc3339());
        assert_eq!(from_status_detail(&account), waits);

        let mut notice = ProviderLimitNotice {
            provider: Some(UsageProvider::ClaudeCode),
            resets_at: Some(at),
        };
        let detail = describe_provider_limit_notice(&notice, Some("Claude Code"));
        assert_eq!(from_status_detail(&detail), waits, "{detail}");

        notice.resets_at = None;
        let detail = describe_provider_limit_notice(&notice, None);
        let unknown = Some(PmLimit { returns_at: None });
        assert_eq!(from_status_detail(&detail), unknown, "{detail}");
        assert_eq!(from_status_detail(ACCOUNT_RESET_UNKNOWN), unknown);

        for other in [
            "",
            RESUMING_ELSEWHERE,
            "Waiting to resume (the tool has no saved conversation)",
            "Approval needed",
        ] {
            assert_eq!(from_status_detail(other), None, "{other}");
        }
    }
}
