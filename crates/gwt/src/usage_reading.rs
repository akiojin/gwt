//! What is left of the usage limits, read where work is about to start
//! (Issue #9052, the launch-resolver specification, FR-020).
//!
//! The usage poller publishes one file for the host. It is parsed again only
//! after it changed, so asking for every waiting Issue costs one stat.

use std::fs::Metadata;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{snapshot_store, ProviderUsage, UsageState};

use crate::environment_choice::{room, Room};
use crate::execution_environments::Store;

type Stamp = (PathBuf, Option<SystemTime>, u64);

static CACHE: Mutex<Option<(Stamp, Arc<Vec<ProviderUsage>>)>> = Mutex::new(None);

/// The rows of the last poll, one per account. Empty when there is none.
pub(crate) fn accounts() -> Arc<Vec<ProviderUsage>> {
    let path = snapshot_store::provider_usage_snapshot_path();
    let stamp = |metadata: Metadata| (path.clone(), metadata.modified().ok(), metadata.len());
    let Ok(stamp) = std::fs::metadata(&path).map(stamp) else {
        return Arc::default();
    };
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, rows)) = cache.as_ref().filter(|(known, _)| *known == stamp) {
        return rows.clone();
    }
    let rows = Arc::new(snapshot_store::read_provider_usage_accounts(&path));
    *cache = Some((stamp, rows.clone()));
    rows
}

/// The account of `tool` new work starts with, and the room it has for
/// `model`: the first of the pool with more than `least` percent left. An
/// account that does not say (`None`) counts as having some. Where none has as
/// much, it is the one with the most left.
pub(crate) fn account_with_room<'a>(
    rows: &[ProviderUsage],
    store: &'a Store,
    tool: &'a str,
    model: &str,
    least: f32,
    now: UtcTimestamp,
) -> (&'a str, Option<Room>) {
    let mut pool = store.accounts_without_extra_charge(tool);
    // Nothing starts on a sign-in its maker refused while another one is there.
    if pool.len() > 1 {
        let taken = |id: &&str| {
            let account = store.account(id);
            !account.is_some_and(crate::account_homes::sign_in_was_refused)
        };
        let good: Vec<&str> = pool.iter().copied().filter(taken).collect();
        if !good.is_empty() {
            pool = good;
        }
    }
    if pool.is_empty() {
        pool.push(tool);
    }
    let mut most: Option<(&str, Room)> = None;
    for account in pool {
        match room_of(rows, tool, account, model, now) {
            Some(room) if room.left <= least => {
                if most.is_none_or(|(_, best)| room.left > best.left) {
                    most = Some((account, room));
                }
            }
            known => return (account, known),
        }
    }
    let (account, room) = most.expect("a pool is never empty");
    (account, Some(room))
}

/// The room one account of `tool` has for `model`, or `None` when nothing says.
pub(crate) fn room_of(
    rows: &[ProviderUsage],
    tool: &str,
    account: &str,
    model: &str,
    now: UtcTimestamp,
) -> Option<Room> {
    rows.iter()
        .find(|row| row.provider.agent_command() == tool && row.pool_account() == account)
        .and_then(|row| room_of_account(row, model, now))
}

fn room_of_account(row: &ProviderUsage, model: &str, now: UtcTimestamp) -> Option<Room> {
    let reported = matches!(row.state, UsageState::Ok | UsageState::Stale { .. })
        .then(|| room(&row.windows, model, now))
        .flatten();
    // Tools that publish no numbers still say on their screen when a limit is
    // hit and when it ends.
    let hit = || {
        let resets_at = row.last_limit.as_ref()?.resets_at?;
        (resets_at.signed_duration_since(now).whole_seconds() > 0).then_some(Room {
            left: 0.0,
            spare: -100.0,
            resets_at: Some(resets_at),
        })
    };
    reported.or_else(hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::usage::{LimitObservation, UsageProvider, UsageWindow, WindowKind};

    fn at(time: &str) -> UtcTimestamp {
        UtcTimestamp::parse_rfc3339(time).unwrap()
    }

    fn now() -> UtcTimestamp {
        at("2026-12-25T00:00:00Z")
    }

    fn row(account: &str, used: f32) -> ProviderUsage {
        let reset = at("2026-12-25T02:30:00Z");
        ProviderUsage {
            pool_account_id: Some(account.into()),
            windows: vec![UsageWindow::new(WindowKind::FiveHour, used, Some(reset))],
            ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::Ok)
        }
    }

    #[test]
    fn a_tool_has_the_room_of_the_account_its_next_session_starts_with() {
        let mut store = Store::default();
        let left = |rows: &[ProviderUsage], store: &Store| {
            let (account, room) =
                account_with_room(rows, store, "codex", "gpt-6.1-sol", 20.0, now());
            (account.to_string(), room.map(|room| room.left))
        };
        let is = |account: &str, left| (account.to_string(), left);
        assert_eq!(
            left(&[row("codex", 25.0)], &store),
            is("codex", Some(75.0)),
            "no pool was registered"
        );
        store.register_account("codex");
        let second = crate::execution_environments::Account {
            id: "codex-2".into(),
            ..store.accounts[0].clone()
        };
        store.accounts.push(second);
        let rows = [row("codex-2", 40.0), row("codex", 85.0)];
        assert_eq!(left(&rows, &store), is("codex-2", Some(60.0)));
        let rows = [row("codex-2", 100.0), row("codex", 85.0)];
        assert_eq!(left(&rows, &store), is("codex", Some(15.0)));
        assert_eq!(
            left(&[row("codex", 100.0)], &store),
            is("codex-2", None),
            "nothing was read of the second one"
        );
    }

    #[test]
    fn a_limit_seen_on_the_screen_counts_where_no_numbers_are_published() {
        let mut row = row("codex", 0.0);
        row.state = UsageState::Unknown {
            reason: "no source".into(),
        };
        assert_eq!(room_of_account(&row, "any", now()), None);
        let mut limit = |reset: &str| {
            row.last_limit = Some(LimitObservation {
                detected_at: now(),
                resets_at: Some(at(reset)),
            });
            room_of_account(&row, "any", now()).map(|room| room.left)
        };
        assert_eq!(limit("2026-12-25T01:00:00Z"), Some(0.0));
        assert_eq!(limit("2026-12-24T23:00:00Z"), None, "it is over");
    }
}
