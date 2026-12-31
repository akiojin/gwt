//! What is left of the usage limits, read where work is about to start
//! (Issue #9052, the launch-resolver specification, FR-020).
//!
//! The usage poller publishes one file for the host, and an agent that is
//! refused leaves the limit of its account in another. They are parsed again
//! only after one changed, so asking for every waiting Issue costs two stats.

use std::fs::Metadata;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::account_limits::{account_limits_path, read_account_limits, AccountLimit};
use gwt_core::usage::{snapshot_store, ProviderUsage, UsageState};

use crate::environment_choice::{room, Room};
use crate::execution_environments::{local_models, Store};

type Stamp = (PathBuf, Option<SystemTime>, u64);
type Stamps = [Option<Stamp>; 2];

static CACHE: Mutex<Option<(Stamps, Arc<Vec<ProviderUsage>>)>> = Mutex::new(None);

/// The rows of the last poll, one per account, with every limit an agent met
/// since. Empty when there is neither.
pub(crate) fn accounts() -> Arc<Vec<ProviderUsage>> {
    let stamp = |path: &PathBuf| {
        let stamp = |metadata: Metadata| (path.clone(), metadata.modified().ok(), metadata.len());
        std::fs::metadata(path).ok().map(stamp)
    };
    let (usage, limits) = (
        snapshot_store::provider_usage_snapshot_path(),
        account_limits_path(),
    );
    let stamps = [stamp(&usage), stamp(&limits)];
    if stamps == [None, None] {
        return Arc::default();
    }
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, rows)) = cache.as_ref().filter(|(known, _)| *known == stamps) {
        return rows.clone();
    }
    let mut rows = match stamps[0] {
        Some(_) => snapshot_store::read_provider_usage_accounts(&usage),
        None => Vec::new(),
    };
    add_limits(&mut rows, read_account_limits(&limits));
    let rows = Arc::new(rows);
    *cache = Some((stamps, rows.clone()));
    rows
}

/// An account that was refused a moment ago is in no poll yet.
fn add_limits(rows: &mut Vec<ProviderUsage>, limits: Vec<AccountLimit>) {
    for limit in limits {
        let known = rows
            .iter_mut()
            .find(|row| row.provider == limit.provider && row.pool_account() == limit.account_id);
        match known {
            Some(row) => row.last_limit = Some(limit.observation),
            None => rows.push(ProviderUsage {
                pool_account_id: Some(limit.account_id),
                last_limit: Some(limit.observation),
                ..ProviderUsage::degraded(limit.provider, UsageState::NoData)
            }),
        }
    }
}

/// The account of a tool that new work starts with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AccountToStart<'a> {
    pub id: &'a str,
    /// What it has left for the model, `None` where nothing says.
    pub room: Option<Room>,
    /// Whether more is left than has to be kept there. One that does not say
    /// counts as having some.
    pub open: bool,
    /// Whether new work takes it only where nothing else has room
    /// ([`Store::is_last_resort`]).
    pub last_resort: bool,
}

/// Whether work of `model`'s level goes elsewhere because a local model does not
/// answer. It takes a plan then where there is one.
fn stands_in_for_a_local_model(model: &str) -> bool {
    crate::launch_wizard::model_ranks::level_of_model(model)
        .is_some_and(|level| local_models::one_is_stopped(level, |_| true))
}

/// The account of `tool` that `model` starts with by the order of the list: the
/// first open one, and where none is open the one with the most left. `kept`
/// says how many percent stay on an account.
pub(crate) fn account_to_start<'a>(
    rows: &[ProviderUsage],
    store: &'a Store,
    tool: &'a str,
    model: &str,
    kept: impl Fn(&str) -> f32,
    now: UtcTimestamp,
) -> AccountToStart<'a> {
    first_open(rows, store, tool, model, kept, pool(store, tool), now)
}

/// The same for new work of an agent, where the accounts take turns: the next
/// one after `last` comes first. A key that was in use before gwt drew comes
/// after all others: an update alone gives it no more to pay for
/// (tools-and-accounts FR-053).
pub(crate) fn account_for_work<'a>(
    rows: &[ProviderUsage],
    store: &'a Store,
    tool: &'a str,
    model: &str,
    kept: impl Fn(&str) -> f32,
    last: Option<&str>,
    now: UtcTimestamp,
) -> AccountToStart<'a> {
    let mut pool = pool(store, tool);
    if let Some(at) = pool.iter().position(|id| Some(*id) == last) {
        pool.rotate_left(at + 1);
    }
    let plans_first = stands_in_for_a_local_model(model);
    pool.sort_by_key(|id| store.is_last_resort(id) || (plans_first && store.bills_each_use(id)));
    first_open(rows, store, tool, model, kept, pool, now)
}

/// What gwt may start `tool` with, in the order of the list.
fn pool<'a>(store: &'a Store, tool: &'a str) -> Vec<&'a str> {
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
    pool
}

fn first_open<'a>(
    rows: &[ProviderUsage],
    store: &Store,
    tool: &str,
    model: &str,
    kept: impl Fn(&str) -> f32,
    pool: Vec<&'a str>,
    now: UtcTimestamp,
) -> AccountToStart<'a> {
    let accounts = pool.into_iter().map(|id| {
        let room = room_of(rows, tool, id, model, now);
        AccountToStart {
            id,
            room,
            open: room.is_none_or(|room| room.left > kept(id)),
            last_resort: store.is_last_resort(id),
        }
    });
    accounts
        .reduce(|best, other| {
            let left = |account: &AccountToStart| account.room.map_or(0.0, |room| room.left);
            if !best.open && (other.open || left(&other) > left(&best)) {
                other
            } else {
                best
            }
        })
        .expect("a pool is never empty")
}

/// What new work of an agent leaves on each account, by the accounts the
/// Project Managers of this computer are on (launch-resolver FR-032).
pub(crate) fn kept_for_project_managers(tool: &str) -> impl Fn(&str) -> f32 {
    let theirs = crate::pm_registry::accounts_of_project_managers(tool);
    move |account| {
        if theirs.contains(account) {
            crate::environment_choice::PROJECT_MANAGER_SHARE
        } else {
            0.0
        }
    }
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
        let limit = row.last_limit.as_ref()?;
        let is_of_another = limit
            .series
            .as_ref()
            .is_some_and(|series| !model.to_ascii_lowercase().contains(series));
        let resets_at = limit.resets_at.filter(|_| !is_of_another)?;
        (resets_at.signed_duration_since(now).whole_seconds() > 0).then_some(Room {
            left: 0.0,
            resets_at: Some(resets_at),
        })
    };
    // Numbers that were read before the refusal say nothing about it.
    let is_newer = row
        .last_limit
        .as_ref()
        .zip(row.fetched_at)
        .is_some_and(|(limit, read_at)| limit.detected_at > read_at);
    if is_newer {
        hit().or(reported)
    } else {
        reported.or_else(hit)
    }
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

    #[test]
    fn a_limit_that_no_poll_saw_yet_counts() {
        let limit = |account: &str| AccountLimit {
            provider: UsageProvider::Codex,
            account_id: account.into(),
            observation: LimitObservation {
                detected_at: now(),
                resets_at: Some(at("2026-12-25T02:00:00Z")),
                series: None,
            },
        };
        let mut rows = vec![ProviderUsage {
            pool_account_id: Some("seen".into()),
            ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::Disabled)
        }];
        rows.push(row("open", 10.0));
        add_limits(&mut rows, vec![limit("seen"), limit("new"), limit("open")]);
        let left = |account: &str| {
            let room = room_of(&rows, "codex", account, "gpt-6-astra", now());
            room.map(|room| room.left)
        };
        assert_eq!([left("seen"), left("new")], [Some(0.0); 2]);
        assert_eq!(left("open"), Some(90.0), "its numbers say more");
        assert_eq!(left("other"), None);
        // Numbers from before the refusal say nothing about it.
        for (read_at, expected) in [
            ("2026-12-24T23:50:00Z", 0.0),
            ("2026-12-25T00:00:00Z", 90.0),
        ] {
            let mut read = row("read", 10.0);
            read.fetched_at = Some(at(read_at));
            let mut rows = vec![read];
            add_limits(&mut rows, vec![limit("read")]);
            let room = room_of(&rows, "codex", "read", "gpt-6-astra", now()).unwrap();
            assert_eq!(room.left, expected, "{read_at}");
        }

        // Fable is used up, and the other series of the account go on.
        let mut of_fable = limit("claude");
        of_fable.provider = UsageProvider::ClaudeCode;
        of_fable.observation.series = Some("fable".into());
        let mut rows = Vec::new();
        add_limits(&mut rows, vec![of_fable]);
        let left = |model| room_of(&rows, "claude", "claude", model, now()).map(|room| room.left);
        assert_eq!(left("claude-fable-5-2"), Some(0.0));
        assert_eq!(left("claude-opus-5-6"), None);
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
        let after = |last: Option<&str>, rows: &[ProviderUsage], store: &Store| {
            let kept = |_: &str| 20.0;
            let account = account_for_work(rows, store, "codex", "gpt-6.1-sol", kept, last, now());
            let left = account.room.map(|room| room.left);
            assert_eq!(account.open, left.is_none_or(|left| left > 20.0));
            (account.id.to_string(), left)
        };
        let left = |rows: &[ProviderUsage], store: &Store| after(None, rows, store);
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
        // AC-029: they take turns however much is left, and a full one none.
        let rows = [row("codex-2", 70.0), row("codex", 10.0)];
        let second = || is("codex-2", Some(30.0));
        assert_eq!(after(Some("codex"), &rows, &store), second());
        assert_eq!(after(Some("codex-2"), &rows, &store).0, "codex");
        assert_eq!(after(Some("gone"), &rows, &store).0, "codex");
        let rows = [row("codex-2", 70.0), row("codex", 80.0)];
        assert_eq!(after(Some("codex-2"), &rows, &store), second());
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
                series: None,
            });
            room_of_account(&row, "any", now()).map(|room| room.left)
        };
        assert_eq!(limit("2026-12-25T01:00:00Z"), Some(0.0));
        assert_eq!(limit("2026-12-24T23:00:00Z"), None, "it is over");
    }
}
