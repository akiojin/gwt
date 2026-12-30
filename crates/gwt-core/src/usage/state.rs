//! Usage freshness and polling-cadence helpers (SPEC-2970 FR-006/FR-007/FR-012).
//!
//! Pure functions with injected `now` so the state machine is deterministic
//! under test.

use time::Duration;

use crate::timestamp::UtcTimestamp;

use super::types::UsageState;

/// Minimum interval between two times gwt asks a tool, Claude Code or Codex,
/// for an account's usage. Claude Code itself gets no answer when it is asked
/// much more often, so this is a hard floor.
pub const ASK_AGAIN_SECS: i64 = 180;

/// Data older than this is rendered as [`UsageState::Stale`]. Chosen well above
/// that floor so a single skipped poll does not flap the UI.
pub const DEFAULT_STALE_AFTER_SECS: i64 = 600;

/// Whether a tool may be asked again now, given when it was asked last.
/// Returns `true` when never asked or when at least [`ASK_AGAIN_SECS`]
/// have elapsed.
pub fn may_ask_again(last_fetch: Option<UtcTimestamp>, now: UtcTimestamp) -> bool {
    match last_fetch {
        None => true,
        Some(last) => now.signed_duration_since(last) >= Duration::seconds(ASK_AGAIN_SECS),
    }
}

/// Age in whole seconds since `fetched_at`, clamped to `0`.
pub fn age_secs(fetched_at: UtcTimestamp, now: UtcTimestamp) -> u64 {
    now.signed_duration_since(fetched_at).whole_seconds().max(0) as u64
}

/// True when `fetched_at` is older than `stale_after_secs`.
pub fn is_stale(fetched_at: UtcTimestamp, now: UtcTimestamp, stale_after_secs: i64) -> bool {
    now.signed_duration_since(fetched_at) > Duration::seconds(stale_after_secs)
}

/// Promote an `Ok` state to `Stale` when its data has aged past the threshold.
/// Non-`Ok` states pass through unchanged.
pub fn apply_staleness(
    state: UsageState,
    fetched_at: Option<UtcTimestamp>,
    now: UtcTimestamp,
    stale_after_secs: i64,
) -> UsageState {
    match (&state, fetched_at) {
        (UsageState::Ok, Some(at)) if is_stale(at, now, stale_after_secs) => UsageState::Stale {
            age_secs: age_secs(at, now),
        },
        _ => state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_780_000_000 + secs, 0).unwrap()
    }

    #[test]
    fn first_fetch_always_allowed() {
        assert!(may_ask_again(None, t(0)));
    }

    #[test]
    fn fetch_blocked_within_floor() {
        assert!(!may_ask_again(Some(t(0)), t(120)));
        assert!(may_ask_again(Some(t(0)), t(180)));
        assert!(may_ask_again(Some(t(0)), t(500)));
    }

    #[test]
    fn age_never_negative() {
        assert_eq!(age_secs(t(100), t(50)), 0);
        assert_eq!(age_secs(t(0), t(42)), 42);
    }

    #[test]
    fn ok_becomes_stale_after_threshold() {
        let out = apply_staleness(UsageState::Ok, Some(t(0)), t(700), DEFAULT_STALE_AFTER_SECS);
        assert_eq!(out, UsageState::Stale { age_secs: 700 });
    }

    #[test]
    fn fresh_ok_unchanged() {
        let out = apply_staleness(UsageState::Ok, Some(t(0)), t(120), DEFAULT_STALE_AFTER_SECS);
        assert_eq!(out, UsageState::Ok);
    }

    #[test]
    fn non_ok_states_pass_through() {
        let out = apply_staleness(
            UsageState::Disabled,
            Some(t(0)),
            t(10_000),
            DEFAULT_STALE_AFTER_SECS,
        );
        assert_eq!(out, UsageState::Disabled);
    }
}
