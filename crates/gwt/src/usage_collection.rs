//! Collects provider usage into a [`UsageSnapshot`] (SPEC-2970).
//!
//! A collection runs only when it is asked for: by the GUI process itself, or
//! by the terminal's gwtd on its behalf (see [`crate::terminal_gwtd`]).
//!
//! Account-level usage is sourced here:
//! - Codex: local rollout files (always allowed when enabled), and what Codex
//!   itself answers when those are old, asked at most every `ASK_AGAIN_SECS`.
//! - Claude: what Claude Code itself answers to `/usage`, opt-in and asked at
//!   most every `ASK_AGAIN_SECS`; the last successful result is cached
//!   in between so the UI keeps showing the value (with staleness applied).
//!
//! Per-session rows are gathered by [`collect_sessions`], which enumerates the
//! gwt session store and reads each session's local rollout / transcript.

use std::collections::{btree_map::Entry, BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gwt_agent::{model_connection::OtherCompany, AgentId, AgentStatus};
use gwt_config::{usage_config::UsageConfig, Settings};
use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{
    cache::UsageCache,
    claude, codex,
    forecast::{usage_pace_path, UsagePace},
    state::{age_secs, apply_staleness, may_ask_again, DEFAULT_STALE_AFTER_SECS},
    zai, ProviderConsumption, ProviderUsage, SessionTelemetry, SessionUsage, UsageProvider,
    UsageSnapshot, UsageState, WindowKind,
};
use time::Duration as SignedDuration;

use crate::execution_environments::model_servers;
use crate::github_apps::keys::{OsSecretStore, SecretStore};

#[path = "usage_collection_sources.rs"]
mod sources;

/// Base polling cadence. What Codex wrote on this computer is read every tick;
/// a tool is asked only as often as [`may_ask_again`] lets it.
pub const TICK_SECS: u64 = 30;

/// Consumption aggregation scans many local files, so it is recomputed at most
/// this often (or immediately on a forced refresh).
const CONSUMPTION_CACHE_SECS: i64 = 300;

/// Resolve calendar boundaries in the host zone; an unknown zone is not UTC.
fn landed_local_day_bounds(
    now: UtcTimestamp,
    zone: &jiff::tz::TimeZone,
) -> Option<(UtcTimestamp, UtcTimestamp)> {
    if zone.is_unknown() {
        return None;
    }
    let today = jiff::Timestamp::from_second(now.timestamp())
        .ok()?
        .to_zoned_datetime(zone.clone());
    let start = today.start_of_day().ok()?.timestamp().as_second();
    let end = today
        .tomorrow()
        .ok()?
        .start_of_day()
        .ok()?
        .timestamp()
        .as_second();
    Some((
        UtcTimestamp::from_unix_seconds(start)?,
        UtcTimestamp::from_unix_seconds(end)?,
    ))
}

/// A complete observation and its conservatively rounded remaining lifetime.
fn landed_measurement(
    observation: &gwt_git::merged_pr_sync::MergedPrObservation,
    base: &str,
    now: UtcTimestamp,
    zone: &jiff::tz::TimeZone,
) -> Option<(usize, u64)> {
    let (start, end) = landed_local_day_bounds(now, zone)?;
    let count = observation.landed_count(base, start, end, now, SignedDuration::seconds(120))?;
    let age_ns = now
        .signed_duration_since(observation.observed_at)
        .whole_nanoseconds();
    let elapsed_ms = (age_ns + 999_999) / 1_000_000;
    let freshness_ms = u64::try_from(120_000_i128.checked_sub(elapsed_ms)?).ok()?;
    let day_ms =
        u64::try_from(end.signed_duration_since(now).whole_nanoseconds() / 1_000_000).ok()?;
    let remaining_ms = freshness_ms.min(day_ms);
    (remaining_ms > 0).then_some((count, remaining_ms))
}

pub fn landed_metric_for_project(root: &std::path::Path) -> Option<(usize, u64)> {
    let observation = gwt_git::merged_pr_sync::read_merged_pr_observation(root)?;
    let base = crate::scheduler::scheduler_implementation_base_branch(root).ok()?;
    let zone = landed_host_timezone()?;
    landed_measurement(&observation, &base, UtcTimestamp::now(), &zone)
}

/// When this computer's day started, for what is counted as today's.
pub fn landed_local_today() -> Option<UtcTimestamp> {
    landed_local_day_bounds(UtcTimestamp::now(), &landed_host_timezone()?).map(|(start, _)| start)
}

pub fn landed_host_timezone() -> Option<jiff::tz::TimeZone> {
    let value = match gwt_core::env::var("TZ") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return None,
    };
    jiff::tz::TimeZone::try_system_with_tz_env(value.as_deref().map(str::as_bytes)).ok()
}

/// How long one project's preferences may keep the collection waiting. Tests
/// share their disk with many others (Issue #3878).
const PREFS_COMMIT_TIMEOUT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(10)
} else {
    std::time::Duration::from_millis(250)
};

/// Account recovery requires repository discovery and a durable prefs
/// transaction. Keep both on the collection worker, including unchanged ticks
/// so newly opened projects and failed writes still receive the observation.
fn reconcile_project_accounts(
    project_roots: &[PathBuf],
    accounts: &[ProviderUsage],
    now: UtcTimestamp,
) {
    let timestamp = now.to_rfc3339_millis();
    let prefs_paths = project_roots
        .iter()
        .map(|root| crate::scheduler_prefs_path_for_repo_path(root))
        .collect::<HashSet<_>>();
    for prefs_path in prefs_paths {
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + PREFS_COMMIT_TIMEOUT,
        );
        if let Err(error) = crate::scheduler::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let mut monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
            let mut changed = false;
            for account in accounts {
                changed |= monitor.reconcile_provider_usage(account, &timestamp);
            }
            if changed {
                *prefs = monitor.prefs();
            }
            Ok(())
        }) {
            tracing::warn!(%error, "provider usage recovery could not be persisted; next poll retries");
        }
    }
}

/// Issue #4908 AC-5: publish this tick's account rows where
/// `issue.monitor.status` reads them. The status bar was the only place these
/// readings went, so a JSON reader could not see the usage a hold sat beside.
/// A failed write costs that reader one tick, never the poll itself.
fn publish_accounts(accounts: &[ProviderUsage], now: UtcTimestamp) {
    let path = gwt_core::usage::snapshot_store::provider_usage_snapshot_path();
    if let Err(error) =
        gwt_core::usage::snapshot_store::write_provider_usage_snapshot(&path, accounts, now)
    {
        tracing::warn!(
            %error,
            path = %path.display(),
            "provider usage snapshot could not be published; issue.monitor.status keeps the previous reading"
        );
    }
}

/// Per-account fetch state: the identity last seen in the account's home, the
/// Codex observation boundary, and the Claude cache and cadence.
#[derive(Default)]
struct AccountState {
    codex_account_id: Option<String>,
    codex_auth_observed: bool,
    codex_authenticated_at: Option<UtcTimestamp>,
    /// What Codex itself last said is left of the plan, and when.
    codex_answer: Option<(codex::CodexAccount, UtcTimestamp)>,
    last_codex_ask: Option<UtcTimestamp>,
    claude_account_id: Option<String>,
    /// The name of the plan, asked for once per sign-in.
    claude_plan: Option<String>,
    cached_claude: Option<ProviderUsage>,
    last_claude_fetch: Option<UtcTimestamp>,
}

impl AccountState {
    /// Returns whether the identity changed.
    fn observe_claude_identity(&mut self, identity: Option<String>) -> bool {
        if self.claude_account_id == identity {
            return false;
        }
        self.claude_account_id = identity;
        self.claude_plan = None;
        self.cached_claude = None;
        true
    }
}

/// Mutable state carried across polls (Claude cache + cadence + version +
/// consumption cache).
#[derive(Default)]
pub struct Poller {
    #[cfg(test)]
    collection_thread: Option<std::thread::ThreadId>,
    transcripts: UsageCache,
    /// The default credential home of each provider (the rows Issues reads).
    primary: AccountState,
    /// Issue #7841: the other pool accounts, by pool account id.
    pool: HashMap<String, AccountState>,
    /// What is left on the plans of other companies' keys, by the id of the
    /// key's row, with the time Z.ai was asked.
    plans: HashMap<String, (UtcTimestamp, ProviderUsage)>,
    /// What is left of the Google plan, with the time Antigravity CLI was asked.
    google: Option<(UtcTimestamp, ProviderUsage)>,
    /// Which account ran each Codex conversation that a pool account with its
    /// own home had a part in. Account homes share `sessions/`, so what the
    /// rollouts say is attributed here.
    codex_owners: CodexOwners,
    /// Whether the installed Claude Code answers `/usage` with numbers.
    claude_tells_usage: bool,
    cached_consumption: Vec<ProviderConsumption>,
    last_consumption_at: Option<UtcTimestamp>,
    known_past: Option<KnownPast>,
    /// What the forecasts are measured from, once it was read.
    pace: Option<UsagePace>,
}

const GOOGLE_ASK_AGAIN_AFTER: SignedDuration = SignedDuration::minutes(5);

/// No official usage source exists for this provider yet (Issue #7841 AC-2).
const NO_OFFICIAL_USAGE_SOURCE: &str = "no official usage source";

/// The usage provider of a pool account's tool.
fn provider_for_tool(tool: &str) -> Option<UsageProvider> {
    sources::usage_provider(&gwt_agent::resolve_agent_id(tool)?)
}

/// The default-home account id of `provider` in the pool store.
fn default_account_id(
    store: &crate::execution_environments::Store,
    provider: UsageProvider,
) -> String {
    store
        .accounts
        .iter()
        .find(|account| {
            account.credential_home.is_none() && provider_for_tool(&account.tool) == Some(provider)
        })
        .map_or_else(
            || provider.agent_command().to_string(),
            |account| account.id.clone(),
        )
}

/// The rows Issues' quota handling and `issue.monitor.status` read: the
/// default home's Codex and Claude rows, as before accounts were pooled, and the
/// plans of other companies' keys (tools-and-accounts FR-044) and of Google
/// (FR-050). A forecast is for people, so none of them sees it (FR-055).
pub fn monitor_rows(accounts: &[ProviderUsage]) -> Vec<ProviderUsage> {
    let mut seen = HashSet::new();
    accounts
        .iter()
        .filter(|account| {
            let of_a_tool = matches!(
                account.provider,
                UsageProvider::Codex | UsageProvider::ClaudeCode | UsageProvider::Antigravity
            );
            account.provider == UsageProvider::ZAi || of_a_tool && seen.insert(account.provider)
        })
        .cloned()
        .map(|mut account| {
            for window in &mut account.windows {
                window.forecast = None;
            }
            account
        })
        .collect()
}

/// Conversation id → when an account began to run it, oldest first. `None` is
/// the account of the default home.
type CodexOwners = HashMap<String, Vec<(UtcTimestamp, Option<String>)>>;

fn codex_owners(sessions: &[Arc<gwt_agent::Session>]) -> CodexOwners {
    let mut owners = CodexOwners::new();
    let with_a_home: HashSet<&str> = sessions
        .iter()
        .filter_map(|session| session.execution_account.as_ref())
        .filter(|account| account.credential_home.is_some())
        .map(|account| account.account_id.as_str())
        .collect();
    for session in sessions {
        if session_provider(&session.agent_id) != Some(UsageProvider::Codex) {
            continue;
        }
        let account = session
            .execution_account
            .as_ref()
            .filter(|account| account.credential_home.is_some())
            .map(|account| account.account_id.clone());
        for id in session.agent_session_id.iter().chain(
            session
                .session_history
                .iter()
                .map(|entry| &entry.agent_session_id),
        ) {
            let runs = owners.entry(id.clone()).or_default();
            runs.push((session.created_at, account.clone()));
            // A gwt that starts again opens a conversation under the Session's
            // own id, also on another account: only the switch tells of the
            // one before.
            if let Some(switch) = session.account_switches.first() {
                let before = Some(&switch.from).filter(|id| with_a_home.contains(id.as_str()));
                runs.push((UtcTimestamp::MIN, before.cloned()));
            }
        }
    }
    owners.retain(|_, runs| runs.iter().any(|(_, account)| account.is_some()));
    for runs in owners.values_mut() {
        runs.sort();
    }
    owners
}

/// Whether `account` ran the conversation of `rollout` at a time, or ever. A
/// conversation goes on from one account to another, and what it said of the
/// first one's limits before that is not the second one's.
fn codex_ran(
    owners: &CodexOwners,
    account: Option<&str>,
    rollout: &std::path::Path,
    at: Option<UtcTimestamp>,
) -> bool {
    let Some(runs) = codex::rollout_session_id(rollout).and_then(|id| owners.get(id)) else {
        return account.is_none();
    };
    match at {
        None => runs.iter().any(|(_, ran)| ran.as_deref() == account),
        Some(at) => runs
            .iter()
            .rfind(|(began, _)| *began <= at)
            .or(runs.first())
            .is_some_and(|(_, ran)| ran.as_deref() == account),
    }
}

/// How a Codex account is asked for its limits: with its `CODEX_HOME`.
type AskCodex = fn(&std::path::Path) -> Option<codex::CodexAccount>;

/// Whether Codex is to be asked, because the numbers at hand are old or a
/// limit has started again since. While its sessions run they write new ones.
fn codex_is_to_be_asked(row: &ProviderUsage, now: UtcTimestamp) -> bool {
    may_ask_again(row.fetched_at, now)
        || row
            .windows
            .iter()
            .any(|window| window.resets_at.is_some_and(|at| at <= now))
}

/// One Codex account's row from what `ran` says is its own, or from what
/// Codex answers when that is old.
#[allow(clippy::too_many_arguments)]
fn codex_row(
    transcripts: &mut UsageCache,
    state: &mut AccountState,
    home: &std::path::Path,
    ran: impl Fn(&std::path::Path, Option<UtcTimestamp>) -> bool,
    ask: AskCodex,
    now: UtcTimestamp,
    force: bool,
) -> (ProviderUsage, bool) {
    let identity = codex::read_auth_account_identity(home);
    let changed = !state.codex_auth_observed || state.codex_account_id != identity;
    if changed {
        state.codex_authenticated_at = if state.codex_auth_observed {
            Some(now)
        } else {
            codex::auth_modified_at(home)
        };
        state.codex_account_id = identity;
        state.codex_auth_observed = true;
        state.codex_answer = None;
        state.last_codex_ask = None;
    }
    let mut read = |state: &AccountState| {
        transcripts.codex_account_matching(
            home,
            now,
            state.codex_authenticated_at,
            state.codex_answer.clone(),
            &ran,
        )
    };
    let mut account = read(state);
    if state.codex_account_id.is_some()
        && account.account_id == state.codex_account_id
        && (force
            || may_ask_again(state.last_codex_ask, now) && codex_is_to_be_asked(&account, now))
    {
        state.last_codex_ask = Some(now);
        // Whoever signed in meanwhile, the next read says whose row this is.
        if let Some(limits) = ask(home) {
            if codex::read_auth_account_identity(home) == state.codex_account_id {
                state.codex_answer = Some((limits, now));
            }
        }
        account = read(state);
    }
    if account.account_id != state.codex_account_id {
        // The auth file changed during collection. Publish identity only;
        // the next tick will establish the new observation boundary.
        return (
            ProviderUsage {
                account_id: account.account_id,
                ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::NoData)
            },
            changed,
        );
    }
    (account, changed)
}

/// How a Claude account is asked, each with the account's own
/// `CLAUDE_CONFIG_DIR` (`None` is Claude Code's usual home).
struct AskClaude {
    version: fn() -> Result<semver::Version, String>,
    usage: fn(Option<&std::path::Path>) -> Option<String>,
    plan: fn(Option<&std::path::Path>) -> Option<String>,
}

const ASK_CLAUDE: AskClaude = AskClaude {
    version: claude::claude_version,
    usage: crate::account_homes::ask_claude_usage,
    plan: crate::account_homes::ask_claude_plan,
};

/// One Claude account's row, from what Claude Code answers in that account's
/// own home. Returns whether the identity changed.
fn claude_row(
    state: &mut AccountState,
    tells_usage: &mut bool,
    home: &std::path::Path,
    config_dir: Option<&std::path::Path>,
    ask: &AskClaude,
    now: UtcTimestamp,
    force: bool,
) -> (ProviderUsage, bool) {
    let mut changed = state.observe_claude_identity(claude::read_profile_account_identity(home));
    if !force && !may_ask_again(state.last_claude_fetch, now) {
        // Asked a moment ago: reuse the cached value with staleness.
        let nothing = ProviderUsage {
            account_id: state.claude_account_id.clone(),
            ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::NoData)
        };
        return (serve_cached_or(&state.cached_claude, now, nothing), changed);
    }
    state.last_claude_fetch = Some(now);
    let answer = claude_answer(tells_usage, config_dir, ask);
    let current = claude::read_profile_account_identity(home);
    if current != state.claude_account_id {
        // Somebody signed in meanwhile: whose numbers these are is not known.
        changed |= state.observe_claude_identity(current);
        return (
            ProviderUsage {
                account_id: state.claude_account_id.clone(),
                ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::NoData)
            },
            changed,
        );
    }
    let unavailable = |reason: String| ProviderUsage {
        account_id: state.claude_account_id.clone(),
        ..ProviderUsage::degraded(
            UsageProvider::ClaudeCode,
            UsageState::Unavailable { reason },
        )
    };
    let row = match answer {
        Ok(claude::UsageAnswer::Plan(account)) => {
            if state.claude_plan.is_none() {
                state.claude_plan = (ask.plan)(config_dir);
            }
            let row = ProviderUsage {
                account_id: state.claude_account_id.clone(),
                plan: state.claude_plan.clone(),
                windows: account.windows,
                extra_usage: account.extra_usage,
                limit_reached: account.limit_reached,
                fetched_at: Some(now),
                ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Ok)
            };
            state.cached_claude = Some(row.clone());
            row
        }
        // Not a passing failure: what was read before is not this sign-in's.
        Ok(claude::UsageAnswer::NoPlan) => {
            let row = unavailable("Claude Code is not signed in to a plan".into());
            state.cached_claude = None;
            row
        }
        // A passing failure keeps the last good value shown as stale instead
        // of wiping the display.
        Ok(claude::UsageAnswer::NotNow) => serve_stale_cached_or(
            &state.cached_claude,
            now,
            unavailable("Claude Code could not get the usage just now".into()),
        ),
        Err(reason) => serve_stale_cached_or(&state.cached_claude, now, unavailable(reason)),
    };
    (row, changed)
}

/// An older Claude Code answers without numbers, so it is not asked.
fn claude_answer(
    tells_usage: &mut bool,
    config_dir: Option<&std::path::Path>,
    ask: &AskClaude,
) -> Result<claude::UsageAnswer, String> {
    if !*tells_usage {
        let version = (ask.version)()
            .map_err(|error| format!("Claude version probe unavailable: {error}"))?;
        if version < claude::TELLS_USAGE_SINCE {
            return Err(format!(
                "Claude Code {version} does not tell its usage; {} or later does",
                claude::TELLS_USAGE_SINCE
            ));
        }
        *tells_usage = true;
    }
    let answer = (ask.usage)(config_dir).and_then(|output| claude::parse_usage_answer(&output));
    // Another version may have been put in its place.
    *tells_usage = matches!(
        answer,
        Some(claude::UsageAnswer::Plan(_) | claude::UsageAnswer::NotNow)
    );
    answer.ok_or_else(|| "Claude Code did not answer".into())
}

impl Poller {
    /// Keep all synchronous work (settings/auth, directory scans, parsing and
    /// publication/account recovery) off async workers and the GUI thread.
    /// HTTP futures still use the shared runtime.
    pub async fn poll_in_background(
        mut self,
        now: UtcTimestamp,
        force: bool,
        project_roots: Vec<PathBuf>,
    ) -> Result<(Self, UsageSnapshot), tokio::task::JoinError> {
        let runtime = tokio::runtime::Handle::current();
        // The worker reads the same settings as its caller, so it installs the
        // caller's environment overrides (SPEC #4072; none in production).
        let env_overrides = gwt_core::env::overrides();
        tokio::task::spawn_blocking(move || {
            let _env_overrides = env_overrides.install();
            let mut snapshot = runtime.block_on(self.poll_once(now, force));
            let monitored = monitor_rows(&snapshot.accounts);
            publish_accounts(&monitored, now);
            reconcile_project_accounts(&project_roots, &monitored, now);
            self.forecast(&mut snapshot.accounts, now);
            (self, snapshot)
        })
        .await
    }

    /// Say of each limit where it is going at the present pace (FR-055). A
    /// record that cannot be written is kept until the next reading is due.
    fn forecast(&mut self, accounts: &mut [ProviderUsage], now: UtcTimestamp) {
        let path = usage_pace_path();
        let pace = self.pace.get_or_insert_with(|| UsagePace::read(&path));
        if pace.observe(accounts, now) {
            if let Err(error) = pace.write(&path) {
                tracing::warn!(%error, path = %path.display(), "the usage pace could not be kept");
            }
        }
    }

    async fn poll_once(&mut self, now: UtcTimestamp, force: bool) -> UsageSnapshot {
        #[cfg(test)]
        {
            self.collection_thread = Some(std::thread::current().id());
        }
        self.transcripts.begin_poll();
        let config = Settings::load().unwrap_or_default().usage;
        let store = crate::execution_environments::load().unwrap_or_default();
        let ledger = gwt_agent::session_ledger::SessionLedgerRead::load(
            &gwt_core::paths::gwt_sessions_dir(),
        )
        .ok();
        self.codex_owners = ledger
            .as_ref()
            .map(|read| codex_owners(read.sessions()))
            .unwrap_or_default();
        let open_conversations = ledger
            .iter()
            .flat_map(|read| read.sessions())
            .filter(|session| is_active_status(session.status))
            .filter_map(|session| session.agent_session_id.clone())
            .collect::<HashSet<_>>();
        self.transcripts
            .note_open_conversations(open_conversations.clone());
        // What is added up over all transcripts starts from a look at those of
        // the last day, or it would show one listing's age on top of its own.
        // Who asks for the numbers gets a look at each of them.
        let look_again = force
            || self.consumption_due(now)
            || self
                .known_past
                .as_ref()
                .is_none_or(|known| known.looked_at.elapsed() >= PAST_SESSIONS_INTERVAL);
        if force {
            self.transcripts.look_at_every_transcript();
        } else if look_again {
            self.transcripts.look_at_recent_transcripts();
        }
        // The registry borrows the poller for this poll only.
        let (providers, mut accounts) = {
            let mut registry = sources::default_account_sources();
            let providers = registry.descriptors();
            let accounts = registry
                .poll_all(&mut sources::PollContext {
                    poller: self,
                    config: &config,
                    now,
                    force,
                })
                .await;
            (providers, accounts)
        };
        for account in &mut accounts {
            account.pool_account_id = Some(default_account_id(&store, account.provider));
        }
        let mut providers: Vec<_> = providers
            .into_iter()
            .map(|mut descriptor| {
                descriptor.default_account_id =
                    Some(default_account_id(&store, descriptor.provider));
                descriptor
            })
            .collect();
        accounts.extend(self.pool_accounts(&config, &store, now, force));
        let plans = self
            .company_plans(&OsSecretStore::MODEL_KEYS, now, force)
            .await;
        // Z.ai is no tool of gwt, so it is named only where there is a key.
        providers.extend(plans.first().map(sources::of_zai));
        accounts.extend(plans);
        gwt_core::usage::account_limits::attach_account_limits(
            &mut accounts,
            &gwt_core::usage::account_limits::read_account_limits(
                &gwt_core::usage::account_limits::account_limits_path(),
            ),
        );
        let consumption = self.consumption(&config, &store, &accounts, now, force);
        let known_past = self.known_past.take().filter(|known| {
            !look_again
                && known.open_conversations == open_conversations
                && known.codex_enabled == config.codex_enabled
        });
        let rows = collect_sessions(
            &config,
            &mut self.transcripts,
            ledger,
            known_past.as_ref().map(|known| &known.open_conversations),
        );
        let (mut sessions, polled, past) = split_past(rows, &open_conversations);
        let known_past = known_past.unwrap_or_else(|| {
            // Only a look at every Session shows which transcripts to forget.
            self.transcripts.end_poll();
            KnownPast {
                looked_at: Instant::now(),
                open_conversations,
                codex_enabled: config.codex_enabled,
                sessions: past,
            }
        });
        let mut past = known_past.sessions.clone();
        polled.iter().for_each(|session| past.add(session));
        sessions.extend(past.0.into_values());
        self.known_past = Some(known_past);
        UsageSnapshot {
            accounts,
            sessions,
            consumption,
            providers,
        }
    }

    /// Issue #7841: one row per pool account other than the default homes,
    /// in pool order. Tools gwt cannot read usage for say so. The default
    /// homes' rows come from the usage source registry (SPEC #7347).
    fn pool_accounts(
        &mut self,
        config: &UsageConfig,
        store: &crate::execution_environments::Store,
        now: UtcTimestamp,
        force: bool,
    ) -> Vec<ProviderUsage> {
        let mut rows = Vec::new();
        let mut kept = HashSet::new();
        for account in &store.accounts {
            let Some(provider) = provider_for_tool(&account.tool) else {
                continue;
            };
            if account.uses_api_key() {
                // Billed by use: no limit of a plan to read.
                continue;
            }
            let home = account.credential_home.as_deref().map(PathBuf::from);
            let mut row = match (provider, home) {
                (_, None) => continue,
                (UsageProvider::Codex, Some(_)) if !config.codex_enabled => {
                    ProviderUsage::degraded(provider, UsageState::Disabled)
                }
                (UsageProvider::ClaudeCode, Some(_)) if !config.claude_account_enabled => {
                    ProviderUsage::degraded(provider, UsageState::Disabled)
                }
                (UsageProvider::Codex, Some(home)) => {
                    kept.insert(account.id.clone());
                    let state = self.pool.entry(account.id.clone()).or_default();
                    let owners = &self.codex_owners;
                    codex_row(
                        &mut self.transcripts,
                        state,
                        &home,
                        |rollout, at| codex_ran(owners, Some(&account.id), rollout, at),
                        crate::account_homes::ask_codex_limits,
                        now,
                        force,
                    )
                    .0
                }
                (UsageProvider::ClaudeCode, Some(home)) => {
                    kept.insert(account.id.clone());
                    let mut state = self.pool.remove(&account.id).unwrap_or_default();
                    let row = claude_row(
                        &mut state,
                        &mut self.claude_tells_usage,
                        &home,
                        Some(&home),
                        &ASK_CLAUDE,
                        now,
                        force,
                    )
                    .0;
                    self.pool.insert(account.id.clone(), state);
                    row
                }
                _ => ProviderUsage::degraded(
                    provider,
                    UsageState::Unknown {
                        reason: NO_OFFICIAL_USAGE_SOURCE.to_string(),
                    },
                ),
            };
            row.pool_account_id = Some(account.id.clone());
            rows.push(row);
        }
        self.pool.retain(|id, _| kept.contains(id));
        rows
    }

    /// One row for every key of Z.ai: what is left of its plan
    /// (tools-and-accounts FR-044).
    async fn company_plans(
        &mut self,
        keys: &dyn SecretStore,
        now: UtcTimestamp,
        force: bool,
    ) -> Vec<ProviderUsage> {
        let servers = model_servers::list().unwrap_or_else(|error| {
            tracing::warn!(%error, "the keys of other companies could not be read");
            Vec::new()
        });
        let mut plans = std::mem::take(&mut self.plans);
        let mut rows = Vec::new();
        for server in &servers {
            if server.other_company() != Some(OtherCompany::ZAi) {
                continue;
            }
            let before = plans.remove(&server.id);
            // A replaced key has a row of its own again.
            let label = server
                .key_end
                .as_ref()
                .map(|end| format!("API key ••••{end}"));
            let before = before.filter(|(_, row)| row.account_label == label);
            let asked = before.as_ref().map(|(asked, _)| *asked);
            if !force && !may_ask_again(asked, now) {
                let (asked, row) = before.expect("a plan that was asked about");
                rows.push(serve_cached_or(&Some(row.clone()), now, row.clone()));
                self.plans.insert(server.id.clone(), (asked, row));
                continue;
            }
            let plan = match model_servers::key_of(keys, server) {
                Ok(Some(key)) => zai::ask(&model_servers::quota_url(), &key).await,
                _ => zai::KeyPlan::Unclear("no credentials"),
            };
            let unclear = matches!(plan, zai::KeyPlan::Unclear(_));
            let fresh = ProviderUsage {
                account_label: label,
                ..zai::usage_row(&server.id, plan, now)
            };
            let before = before.map(|(_, row)| row);
            rows.push(match unclear {
                true => serve_stale_cached_or(&before, now, fresh.clone()),
                false => fresh.clone(),
            });
            let kept = before.filter(|_| unclear).unwrap_or(fresh);
            self.plans.insert(server.id.clone(), (now, kept));
        }
        rows
    }

    fn consumption_due(&self, now: UtcTimestamp) -> bool {
        self.last_consumption_at.is_none_or(|at| {
            now.signed_duration_since(at) >= SignedDuration::seconds(CONSUMPTION_CACHE_SECS)
        })
    }

    /// Daily/weekly consumption rollups. Heavy (scans many files), so it is
    /// cached for [`CONSUMPTION_CACHE_SECS`] unless `force` is set. The weekly
    /// window start per provider comes from the account snapshot's weekly
    /// `resets_at` (FR: "this week" aligned to the rate-limit window).
    fn consumption(
        &mut self,
        config: &UsageConfig,
        store: &crate::execution_environments::Store,
        accounts: &[ProviderUsage],
        now: UtcTimestamp,
        force: bool,
    ) -> Vec<ProviderConsumption> {
        if !force && !self.consumption_due(now) {
            return self.cached_consumption.clone();
        }
        let mut out = Vec::new();
        if config.codex_enabled {
            if let Some(home) = codex::codex_home() {
                let week_start = week_start_for(accounts, UsageProvider::Codex, now);
                out.push(self.transcripts.codex_consumption(&home, week_start, now));
            }
        }
        // Claude consumption is read from local transcripts only, so it does not
        // require the account opt-in (mirrors Claude per-session usage).
        // Codex accounts keep their conversations in one place; each added
        // Claude account has its own.
        let homes = crate::account_homes::claude_history_homes(store);
        if !homes.is_empty() {
            let homes: Vec<_> = homes.iter().map(PathBuf::as_path).collect();
            let week_start = week_start_for(accounts, UsageProvider::ClaudeCode, now);
            out.push(self.transcripts.claude_consumption(&homes, week_start, now));
        }
        // Grok says nowhere how much is left; what it used is in its own logs
        // on this computer. Who has none is not told a zero.
        let homes = crate::account_homes::grok_history_homes(store);
        if homes.iter().any(|home| home.join("sessions").is_dir()) {
            let homes: Vec<_> = homes.iter().map(PathBuf::as_path).collect();
            let week_start = week_start_for(accounts, UsageProvider::GrokBuild, now);
            out.push(self.transcripts.grok_consumption(&homes, week_start, now));
        }
        self.cached_consumption = out.clone();
        self.last_consumption_at = Some(now);
        out
    }

    /// The default Codex home's row. Conversations run by another pool
    /// account are that account's, not this one's.
    fn codex_account(
        &mut self,
        config: &UsageConfig,
        now: UtcTimestamp,
        force: bool,
    ) -> ProviderUsage {
        if !config.codex_enabled {
            return ProviderUsage::degraded(UsageProvider::Codex, UsageState::Disabled);
        }
        let Some(home) = codex::codex_home() else {
            return ProviderUsage::degraded(UsageProvider::Codex, UsageState::NoData);
        };
        let owners = &self.codex_owners;
        let (account, changed) = codex_row(
            &mut self.transcripts,
            &mut self.primary,
            &home,
            |rollout, at| codex_ran(owners, None, rollout, at),
            crate::account_homes::ask_codex_limits,
            now,
            force,
        );
        if changed {
            self.last_consumption_at = None;
        }
        account
    }

    /// The row of the one Google account of Antigravity CLI
    /// (tools-and-accounts FR-050). Asking starts the CLI, so it is asked less
    /// often than the services gwt can ask itself.
    fn google_account(&mut self, now: UtcTimestamp, force: bool) -> ProviderUsage {
        if !crate::antigravity_cli::is_signed_in() {
            self.google = None;
            return ProviderUsage::degraded(
                UsageProvider::Antigravity,
                UsageState::Unknown {
                    reason: "not signed in".into(),
                },
            );
        }
        let kept = self.google.as_ref().map(|(_, row)| row.clone());
        let due = self
            .google
            .as_ref()
            .is_none_or(|(asked, _)| now - *asked >= GOOGLE_ASK_AGAIN_AFTER);
        if !force && !due {
            return serve_cached_or(
                &kept,
                now,
                kept.clone().expect("a plan that was asked about"),
            );
        }
        let fresh = crate::antigravity_cli::usage(now);
        let good = fresh
            .clone()
            .filter(|row| matches!(row.state, UsageState::Ok));
        let shown = good.clone().unwrap_or_else(|| {
            let unclear = UsageState::Unavailable {
                reason: "Antigravity CLI gave no answer".into(),
            };
            let fallback = fresh
                .unwrap_or_else(|| ProviderUsage::degraded(UsageProvider::Antigravity, unclear));
            serve_stale_cached_or(&kept, now, fallback)
        });
        self.google = Some((now, good.or(kept).unwrap_or_else(|| shown.clone())));
        shown
    }

    /// The default Claude home's row.
    fn claude_account(
        &mut self,
        config: &UsageConfig,
        now: UtcTimestamp,
        force: bool,
    ) -> ProviderUsage {
        if !config.claude_account_enabled {
            return ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Disabled);
        }
        let Some(home) = claude::claude_home() else {
            return ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::NoData);
        };
        // Set, it is where Claude Code looks when the person starts it.
        let config_dir = gwt_core::env::var("CLAUDE_CONFIG_DIR")
            .ok()
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        let (account, changed) = claude_row(
            &mut self.primary,
            &mut self.claude_tells_usage,
            &home,
            config_dir.as_deref(),
            &ASK_CLAUDE,
            now,
            force,
        );
        if changed {
            self.last_consumption_at = None;
        }
        account
    }
}

/// Serve the last good cached account (as stale) when present, else the given
/// fallback. Keeps a transient fetch failure (e.g. 429) from wiping a usable
/// display. "Good" = the cached value carries windows or credits.
fn serve_cached_or(
    cached: &Option<ProviderUsage>,
    now: UtcTimestamp,
    fallback: ProviderUsage,
) -> ProviderUsage {
    match cached {
        Some(c) if !c.windows.is_empty() || c.extra_usage.is_some() => {
            let mut c = c.clone();
            c.state = apply_staleness(c.state, c.fetched_at, now, DEFAULT_STALE_AFTER_SECS);
            c
        }
        _ => fallback,
    }
}

/// Serve the last good account explicitly as stale after a failed refresh.
/// Unlike [`serve_cached_or`], this does not wait for the normal age threshold:
/// the attempted refresh already proved the displayed value is no longer fresh.
fn serve_stale_cached_or(
    cached: &Option<ProviderUsage>,
    now: UtcTimestamp,
    fallback: ProviderUsage,
) -> ProviderUsage {
    match cached {
        Some(cached) if !cached.windows.is_empty() || cached.extra_usage.is_some() => {
            let mut cached = cached.clone();
            cached.state = UsageState::Stale {
                age_secs: cached
                    .fetched_at
                    .map(|fetched_at| age_secs(fetched_at, now))
                    .unwrap_or(0),
            };
            cached
        }
        _ => fallback,
    }
}

/// Start instant of the weekly consumption window: the provider's weekly
/// rate-limit `resets_at` minus 7 days, or a rolling 7-day fallback.
fn week_start_for(
    accounts: &[ProviderUsage],
    provider: UsageProvider,
    now: UtcTimestamp,
) -> UtcTimestamp {
    accounts
        .iter()
        .find(|a| a.provider == provider)
        .and_then(|a| a.windows.iter().find(|w| w.kind == WindowKind::Weekly))
        .and_then(|w| w.resets_at)
        .map(|reset| reset - SignedDuration::days(7))
        .unwrap_or_else(|| now - SignedDuration::days(7))
}

/// Map a gwt agent id to a usage provider (only Codex / Claude Code are in
/// scope; FR-014).
fn session_provider(agent_id: &AgentId) -> Option<UsageProvider> {
    match agent_id {
        AgentId::Codex => Some(UsageProvider::Codex),
        AgentId::ClaudeCode => Some(UsageProvider::ClaudeCode),
        _ => None,
    }
}

/// Whether a session is currently active enough to show per-session usage.
/// Sessions that ended, added up for each project, provider and member. The
/// windows only show sums of them, and a machine keeps tens of thousands
/// (Issue #8121). A value that one Session does not know is unknown for the sum
/// too, and so is a measurement that failed.
#[derive(Clone, Default)]
struct PastSessions(BTreeMap<(PathBuf, &'static str, Option<String>), SessionUsage>);

impl PastSessions {
    fn add(&mut self, session: &SessionUsage) {
        // Without a project it belongs to no window.
        let Some(project) = session.project_path.clone() else {
            return;
        };
        let member = session.agent_member_id.clone();
        let session_id = format!("past-{}", member.as_deref().unwrap_or("unassigned"));
        let key = (project, session.provider.as_str(), member);
        match self.0.entry(key) {
            Entry::Occupied(mut total) => add_session(total.get_mut(), session),
            Entry::Vacant(total) => {
                total.insert(SessionUsage {
                    session_id,
                    provider_session_id: None,
                    model: None,
                    substituted_for: None,
                    reported_context_left_pct: None,
                    context_used_tokens: None,
                    context_limit_tokens: None,
                    context_left_pct: None,
                    ..session.clone()
                });
            }
        }
    }
}

/// The past Sessions as of the last look at all of them.
struct KnownPast {
    looked_at: Instant,
    /// What the look depended on.
    open_conversations: HashSet<String>,
    codex_enabled: bool,
    sessions: PastSessions,
}

/// Look at every past Session again after this long. The open conversations
/// are read on every poll, and one that opens or ends asks for a look at once,
/// so what waits is a conversation that went on outside gwt, or a past Session
/// that was given to another member or project. One that was left for more than
/// a day waits for the longer interval of the listing.
const PAST_SESSIONS_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Split off the past Sessions, whose conversations are not open now, from
/// those that every poll reads. A conversation counts once in a project, and a
/// running Session comes before a past one.
fn split_past(
    rows: Vec<SessionUsage>,
    open_conversations: &HashSet<String>,
) -> (Vec<SessionUsage>, Vec<SessionUsage>, PastSessions) {
    let conversation = |session: &SessionUsage| {
        let id = session.provider_session_id.as_ref();
        (session.provider, id.unwrap_or(&session.session_id).clone())
    };
    let (active, inactive): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row.active);
    let running = active.iter().map(conversation).collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    let mut past = PastSessions::default();
    let mut polled = Vec::new();
    for row in inactive {
        let conversation = conversation(&row);
        if running.contains(&conversation) || !seen.insert((row.project_path.clone(), conversation))
        {
            continue;
        }
        let id = row.provider_session_id.as_ref();
        if id.is_some_and(|id| open_conversations.contains(id)) {
            polled.push(row);
        } else {
            past.add(&row);
        }
    }
    (active, polled, past)
}

fn add_session(total: &mut SessionUsage, session: &SessionUsage) {
    fn add(total: &mut Option<u64>, tokens: Option<u64>) {
        *total = total
            .zip(tokens)
            .map(|(total, tokens)| total.saturating_add(tokens));
    }
    total.input_tokens = total.input_tokens.saturating_add(session.input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(session.output_tokens);
    total.total_tokens = total.total_tokens.saturating_add(session.total_tokens);
    add(&mut total.cache_read_tokens, session.cache_read_tokens);
    add(
        &mut total.cache_creation_tokens,
        session.cache_creation_tokens,
    );
    let severity = |state: &UsageState| match state {
        UsageState::Ok => 0,
        UsageState::NoData | UsageState::Unknown { .. } => 1,
        UsageState::Unavailable { .. } | UsageState::Stale { .. } | UsageState::Disabled => 2,
    };
    if severity(&session.state) > severity(&total.state) {
        total.state = session.state.clone();
    }
    let known = session.telemetry.as_ref();
    if total.telemetry.is_none() {
        total.telemetry = known.map(|known| SessionTelemetry {
            today_tokens: None,
            today_input_tokens: None,
            today_cache_read_tokens: None,
            today_cache_creation_tokens: None,
            today_output_tokens: None,
            ..known.clone()
        });
    } else if let Some(total) = &mut total.telemetry {
        for (total, tokens) in [
            (
                &mut total.today_tokens,
                known.and_then(|known| known.today_tokens),
            ),
            (
                &mut total.today_input_tokens,
                known.and_then(|known| known.today_input_tokens),
            ),
            (
                &mut total.today_cache_read_tokens,
                known.and_then(|known| known.today_cache_read_tokens),
            ),
            (
                &mut total.today_cache_creation_tokens,
                known.and_then(|known| known.today_cache_creation_tokens),
            ),
            (
                &mut total.today_output_tokens,
                known.and_then(|known| known.today_output_tokens),
            ),
        ] {
            add(total, tokens);
        }
    }
}

fn is_active_status(status: AgentStatus) -> bool {
    matches!(
        status,
        AgentStatus::Running
            | AgentStatus::Idle
            | AgentStatus::WaitingInput
            | AgentStatus::Interrupted
    )
}

fn collect_sessions(
    config: &UsageConfig,
    cache: &mut UsageCache,
    ledger: Option<gwt_agent::session_ledger::SessionLedgerRead>,
    only: Option<&HashSet<String>>,
) -> Vec<SessionUsage> {
    collect_sessions_with_clock(config, cache, ledger, only, UtcTimestamp::now)
}

/// Whether all these Sessions are one Session and its restores, in one
/// project. Only the recorded links count; nothing is guessed from a name.
fn one_restore_chain(
    sessions: &[&gwt_agent::Session],
    restored_from: &HashMap<&str, &str>,
) -> bool {
    let project = |session: &gwt_agent::Session| {
        dunce::canonicalize(
            session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path),
        )
        .ok()
    };
    let Some(first) = sessions.first().and_then(|session| project(session)) else {
        return false;
    };
    // The Session every chain starts from. A record that names itself, or a
    // circle of them, starts nowhere.
    let origin = |session: &gwt_agent::Session| {
        let mut id = session.id.as_str();
        let mut seen = HashSet::from([id]);
        while let Some(source) = restored_from.get(id) {
            if !seen.insert(source) {
                return None;
            }
            id = source;
        }
        Some(id.to_owned())
    };
    let start = origin(sessions[0]);
    start.is_some()
        && sessions
            .iter()
            .all(|session| project(session).as_ref() == Some(&first) && origin(session) == start)
}

/// Read only conversations referenced by the gwt ledger. Historical rows keep
/// their Session/member identity for Today; only the current active conversation
/// participates in the existing per-agent table. Missing or ambiguous evidence
/// stays NoData instead of silently becoming a measured zero.
///
/// With `only`, the Sessions of other conversations are left out.
#[cfg(test)]
fn collect_sessions_at(
    config: &UsageConfig,
    cache: &mut UsageCache,
    now: UtcTimestamp,
) -> Vec<SessionUsage> {
    collect_sessions_with_clock(config, cache, None, None, || now)
}

fn collect_sessions_with_clock(
    config: &UsageConfig,
    cache: &mut UsageCache,
    ledger: Option<gwt_agent::session_ledger::SessionLedgerRead>,
    only: Option<&HashSet<String>>,
    clock: impl FnOnce() -> UtcTimestamp,
) -> Vec<SessionUsage> {
    #[derive(PartialEq, Eq)]
    enum ConversationOwner {
        Member(String),
        ProjectManager(PathBuf),
    }

    let mut out = Vec::new();
    let dir = gwt_core::paths::gwt_sessions_dir();
    let codex_home = codex::codex_home();
    let sessions = match ledger {
        Some(read) if read.directory() == dir => read.into_current().unwrap_or_default(),
        _ => gwt_agent::session_ledger::load_sessions_shared(&dir).unwrap_or_default(),
    };
    // Borrowed from the ledger's Sessions: a host keeps tens of thousands of
    // them, and every poll walks them all (Issue #8121).
    let expected = if only.is_some() { 0 } else { sessions.len() };
    let mut references = Vec::with_capacity(expected);
    let mut owners: HashMap<(UsageProvider, &str), Vec<&gwt_agent::Session>> =
        HashMap::with_capacity(expected);
    // What each Session was restored from.
    let mut restored_from: HashMap<&str, &str> = HashMap::new();
    for session in &sessions {
        let session: &gwt_agent::Session = session;
        if let Some(source) = &session.restore_source_session_id {
            restored_from.insert(session.id.as_str(), source.as_str());
        }
        let Some(provider) = session_provider(&session.agent_id) else {
            continue;
        };
        if provider == UsageProvider::Codex && !config.codex_enabled {
            continue;
        }
        let mut ids = Vec::<&str>::new();
        for id in session.agent_session_id.iter().map(String::as_str).chain(
            session
                .session_history
                .iter()
                .map(|entry| entry.agent_session_id.as_str()),
        ) {
            if !id.trim().is_empty() && !ids.contains(&id) {
                ids.push(id);
            }
        }
        let has_conversation = !ids.is_empty();
        ids.retain(|id| only.is_none_or(|only| only.contains(*id)));
        if !has_conversation && is_active_status(session.status) {
            ids.push("");
        }
        for id in ids {
            owners.entry((provider, id)).or_default().push(session);
            references.push((session, provider, id));
        }
    }
    let confirmed_identity = |session: &gwt_agent::Session| {
        #[cfg(test)]
        CONFIRMED_IDENTITY_CALLS.with(|calls| calls.set(calls.get() + 1));
        let project = dunce::canonicalize(
            session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path),
        )
        .ok()?;
        if let Some(member) = session
            .agent_member_id
            .as_ref()
            .filter(|id| !id.trim().is_empty())
        {
            return Some((ConversationOwner::Member(member.clone()), project));
        }
        // The resident PM has no roster member. Its canonical project-owned
        // container is the stable identity retained across restored Sessions.
        let worktree = dunce::canonicalize(&session.worktree_path).ok()?;
        if !crate::pm_registry::is_canonical_pm_worktree(&worktree) {
            return None;
        }
        let expected = crate::pm_registry::pm_worktree_path_for_repo_path(&project);
        (dunce::canonicalize(expected).ok().as_ref() == Some(&worktree))
            .then_some((ConversationOwner::ProjectManager(worktree), project))
    };
    let mut registered_pms = HashMap::<PathBuf, Option<String>>::new();
    let mut conversation_decisions = HashMap::new();
    // Thousands of sessions share a few project folders.
    let mut project_paths = HashMap::<PathBuf, Option<PathBuf>>::new();
    for (session, provider, agent_sid) in references {
        let (ambiguous, selected_session_id) = conversation_decisions
            .entry((provider, agent_sid))
            .or_insert_with_key(|conversation_key| {
                let conversation_owners = owners
                    .get(conversation_key)
                    .expect("every conversation reference has an owner");
                let identity = conversation_owners
                    .first()
                    .filter(|_| conversation_owners.len() > 1)
                    .and_then(|owner| confirmed_identity(owner));
                let same_identity = identity.as_ref().is_some_and(|identity| {
                    conversation_owners
                        .iter()
                        .all(|owner| confirmed_identity(owner).as_ref() == Some(identity))
                });
                // Work that went on under another member, or under none, is
                // the same work where the records say what it was restored
                // from (work-slots FR-022).
                let ambiguous = conversation_owners.len() > 1
                    && !same_identity
                    && !one_restore_chain(conversation_owners, &restored_from);
                let selected_session_id = if !ambiguous && conversation_owners.len() > 1 {
                    // A restore can retain the same provider conversation across gwt
                    // Sessions. Prefer the registered PM, otherwise the newest exact
                    // project/member owner, and count the conversation only once.
                    // Ledger status is a display hint, never a proof of physical liveness.
                    let registered_pm = identity.as_ref().and_then(|(owner, project)| {
                        let ConversationOwner::ProjectManager(worktree) = owner else {
                            return None;
                        };
                        registered_pms
                            .entry(project.clone())
                            .or_insert_with(|| {
                                let registration = crate::pm_registry::load_pm_prefs(
                                    &crate::pm_registry::pm_prefs_path_for_repo_path(project),
                                )
                                .ok()?
                                .registration?;
                                (dunce::canonicalize(registration.worktree_path)
                                    .ok()
                                    .as_ref()
                                    == Some(worktree))
                                .then_some(registration.session_id)
                            })
                            .as_deref()
                    });
                    let selected = registered_pm
                        .and_then(|id| conversation_owners.iter().find(|owner| owner.id == id))
                        .or_else(|| {
                            conversation_owners.iter().max_by(|a, b| {
                                (a.created_at, a.updated_at, &a.id).cmp(&(
                                    b.created_at,
                                    b.updated_at,
                                    &b.id,
                                ))
                            })
                        })
                        .expect("a shared conversation has owners");
                    Some(selected.id.as_str())
                } else {
                    None
                };
                (ambiguous, selected_session_id)
            });
        if selected_session_id.is_some_and(|selected| selected != session.id) {
            continue;
        }
        let usage_home = if *ambiguous || agent_sid.is_empty() {
            None
        } else {
            match provider {
                UsageProvider::Codex => session
                    .codex_auth_root
                    .as_ref()
                    .map(|root| &root.path)
                    .or(codex_home.as_ref())
                    .cloned(),
                UsageProvider::ClaudeCode => crate::account_homes::claude_session_home(session),
                _ => None,
            }
        };
        let usage = usage_home.as_deref().and_then(|home| match provider {
            UsageProvider::Codex => cache.codex_session(home, agent_sid),
            UsageProvider::ClaudeCode => cache.claude_session(home, agent_sid),
            _ => None,
        });
        let telemetry_home = usage.as_ref().and(usage_home);
        // `session_provider` maps only Codex and Claude sessions.
        let mut usage = usage.unwrap_or_else(|| match provider {
            UsageProvider::ClaudeCode => claude::parse_claude_transcript(agent_sid, ""),
            _ => codex::parse_codex_session(agent_sid, ""),
        });
        usage.session_id = session.id.clone();
        usage.provider_session_id = (!agent_sid.is_empty()).then(|| agent_sid.to_owned());
        usage.agent_member_id = session.agent_member_id.clone();
        let project = session
            .project_state_root
            .as_ref()
            .unwrap_or(&session.worktree_path);
        usage.project_path = match project_paths.get(project) {
            Some(path) => path.clone(),
            None => {
                let path = dunce::canonicalize(project).ok();
                project_paths.insert(project.clone(), path.clone());
                path
            }
        };
        usage.active = is_active_status(session.status)
            && (session.agent_session_id.as_deref() == Some(agent_sid) || agent_sid.is_empty());
        usage.eligible = session.backend_id.is_none();
        if usage.active && usage.eligible {
            note_model_substitution(&dir, session, &mut usage);
        }
        out.push((usage, telemetry_home));
    }
    // Every transcript is frozen before one common clock, including across a
    // minute rollover. Projection must not reread a provider file after this.
    let observed = clock();
    out.into_iter()
        .map(|(mut usage, home)| {
            if let Some(home) = home {
                cache.project_session_telemetry_at(&home, &mut usage, observed);
            }
            usage
        })
        .collect()
}

/// Show that another model stands in for the requested one, and keep it with
/// the Session (Issue #9052). The Session is written once per change.
fn note_model_substitution(
    dir: &std::path::Path,
    session: &gwt_agent::Session,
    usage: &mut SessionUsage,
) {
    usage.substituted_for = session.model_substituted_for(usage.model.as_deref());
    let Some(requested) = usage.substituted_for.clone() else {
        return;
    };
    // Nothing observed yet leaves what the launch recorded.
    let Some(used) = usage.model.clone() else {
        return;
    };
    let substitution = Some(gwt_agent::ModelSubstitution {
        requested,
        used: Some(used),
    });
    if session.model_substitution == substitution {
        return;
    }
    if let Err(error) = gwt_agent::update_session_if_changed(dir, &session.id, |current| {
        // A Session relaunched since the ledger was read is judged next time.
        if current.model == session.model
            && current.model_substitution == session.model_substitution
        {
            current.model_substitution = substitution;
        }
        Ok(())
    }) {
        tracing::warn!(session_id = %session.id, %error, "the model substitution was not recorded");
    }
}

#[cfg(test)]
thread_local! {
    static CONFIRMED_IDENTITY_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "usage_collection_performance_tests.rs"]
mod performance_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landed_local_day_respects_dst_and_unknown_timezone() {
        let at = UtcTimestamp::parse_rfc3339("2024-03-10T12:00:00Z").unwrap();
        let zone = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let bounds = landed_local_day_bounds(at, &zone).unwrap();
        assert_eq!(bounds.0.to_rfc3339_seconds(), "2024-03-10T05:00:00Z");
        assert_eq!(bounds.1.to_rfc3339_seconds(), "2024-03-11T04:00:00Z");
        assert_eq!(
            landed_local_day_bounds(at, &jiff::tz::TimeZone::unknown()),
            None
        );
    }

    #[test]
    fn landed_count_requires_fresh_complete_observation_and_correct_base() {
        use gwt_git::merged_pr_sync::{MergedPrObservation, MergedPrRecord};
        let now = UtcTimestamp::parse_rfc3339("2024-03-10T12:00:00Z").unwrap();
        let timestamp = "2024-03-10T11:30:00Z".to_string();
        let observation = MergedPrObservation {
            observed_at: UtcTimestamp::parse_rfc3339("2024-03-10T11:58:01Z").unwrap(),
            newest_updated_at: Some(timestamp.clone()),
            oldest_updated_at: Some(timestamp.clone()),
            exhausted: true,
            merged: vec![MergedPrRecord {
                number: 42,
                head_ref: "work/issue-42".into(),
                base_ref: Some("develop".into()),
                head_sha: None,
                merge_sha: None,
                merged_at: Some(timestamp.clone()),
                updated_at: timestamp,
            }],
        };
        let zone = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(
            landed_measurement(&observation, "develop", now, &zone),
            Some((1, 1000))
        );
        assert_eq!(
            landed_measurement(&observation, "main", now, &zone),
            Some((0, 1000))
        );
        let stale = UtcTimestamp::parse_rfc3339("2024-03-10T12:00:01Z").unwrap();
        assert_eq!(
            landed_measurement(&observation, "develop", stale, &zone),
            None
        );
        let mut incomplete = observation.clone();
        incomplete.exhausted = false;
        assert_eq!(landed_measurement(&incomplete, "develop", now, &zone), None);
        assert_eq!(
            landed_measurement(&observation, "develop", now, &jiff::tz::TimeZone::unknown()),
            None
        );
    }

    #[test]
    fn landed_host_timezone_respects_scoped_override() {
        let _tz = gwt_core::test_support::ScopedEnvOverride::set("TZ", "EST5EDT,M3.2.0,M11.1.0");
        let zone = landed_host_timezone().unwrap();
        let at = UtcTimestamp::parse_rfc3339("2024-03-10T12:00:00Z").unwrap();
        let bounds = landed_local_day_bounds(at, &zone).unwrap();
        assert_eq!(bounds.0.to_rfc3339_seconds(), "2024-03-10T05:00:00Z");
        assert_eq!(bounds.1.to_rfc3339_seconds(), "2024-03-11T04:00:00Z");
    }

    #[test]
    fn landed_measurement_expires_at_the_next_local_day() {
        use gwt_git::merged_pr_sync::MergedPrObservation;
        let now = UtcTimestamp::parse_rfc3339("2024-03-11T03:59:59Z").unwrap();
        let observation = MergedPrObservation {
            observed_at: now,
            newest_updated_at: None,
            oldest_updated_at: None,
            exhausted: true,
            merged: vec![],
        };
        let zone = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(
            landed_measurement(&observation, "develop", now, &zone),
            Some((0, 1000))
        );
    }

    #[test]
    fn collect_sessions_freezes_reads_before_one_observation_clock() {
        use std::io::Write;

        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex_home = home.path().join("codex");
        let claude_home = home.path().join("claude");
        let _codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", &codex_home);
        let _claude =
            gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude_home);
        let observed = UtcTimestamp::parse_rfc3339("2026-10-28T00:30:01Z").unwrap();
        let event = |provider, at: UtcTimestamp| {
            let value = match provider {
                UsageProvider::Codex => serde_json::json!({"timestamp": at, "payload": {
                "type": "token_count", "info": {
                    "total_token_usage": {"input_tokens": at.timestamp(), "output_tokens": 2},
                    "last_token_usage": {"input_tokens": 10, "cached_input_tokens": 0, "output_tokens": 2}
                }}}),
                _ => {
                    serde_json::json!({"timestamp": at, "type": "assistant",
                    "message": {"usage": {"input_tokens": 10, "output_tokens": 2,
                        "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}})
                }
            };
            value.to_string() + "\n"
        };
        let paths = [
            (
                UsageProvider::Codex,
                AgentId::Codex,
                codex_home.join("sessions/rollout-clock-codex.jsonl"),
            ),
            (
                UsageProvider::ClaudeCode,
                AgentId::ClaudeCode,
                claude_home.join("projects/project/clock-claude.jsonl"),
            ),
        ];
        for (provider, agent, path) in &paths {
            let sid = if *provider == UsageProvider::Codex {
                "clock-codex"
            } else {
                "clock-claude"
            };
            let mut session = gwt_agent::Session::new(home.path(), "work/clock", agent.clone());
            session.agent_session_id = Some(sid.to_owned());
            session.agent_member_id = Some(sid.to_owned());
            session.status = AgentStatus::Running;
            session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                path,
                event(*provider, observed - SignedDuration::seconds(1)),
            )
            .unwrap();
        }
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        let mut cache = UsageCache::default();
        let identity_calls_before = CONFIRMED_IDENTITY_CALLS.get();
        let rows = collect_sessions_with_clock(&config, &mut cache, None, None, || {
            // This append occurs after observation ends and belongs to the next poll.
            for (provider, _, path) in &paths {
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(path)
                    .unwrap()
                    .write_all(event(*provider, observed + SignedDuration::minutes(1)).as_bytes())
                    .unwrap();
            }
            observed
        });
        assert_eq!(
            CONFIRMED_IDENTITY_CALLS.get() - identity_calls_before,
            0,
            "singleton conversation owners need no identity comparison"
        );
        assert_eq!(rows.len(), 2);
        for row in rows {
            let telemetry = row.telemetry.unwrap();
            assert_eq!(telemetry.quality, "measured");
            assert_eq!(telemetry.today_tokens, Some(12));
            assert_eq!(
                telemetry.minute_buckets.last().unwrap().started_at,
                observed - SignedDuration::seconds(1)
            );
            assert_eq!(telemetry.minute_buckets.last().unwrap().tokens, Some(12));
        }
        // An event beyond the real observation end remains untrusted, then becomes measured.
        cache.begin_poll();
        let future = collect_sessions_at(&config, &mut cache, observed);
        assert!(future
            .iter()
            .all(|row| row.telemetry.as_ref().unwrap().quality == "partial"));
        let next = collect_sessions_at(&config, &mut cache, observed + SignedDuration::seconds(61));
        assert!(next
            .iter()
            .all(|row| row.telemetry.as_ref().unwrap().today_tokens == Some(24)));
    }

    #[test]
    fn collect_sessions_preserves_history_and_refuses_ambiguous_conversations() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex_home = home.path().join("codex");
        let _codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", &codex_home);
        std::fs::create_dir_all(codex_home.join("sessions")).unwrap();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let make_session = |sid: &str, member: &str, status| {
            let mut session = gwt_agent::Session::new(home.path(), "work/usage", AgentId::Codex);
            session.agent_session_id = Some(sid.to_owned());
            session.agent_member_id = Some(member.to_owned());
            session.project_state_root = Some(home.path().to_owned());
            session.status = status;
            session
        };
        let mut current = make_session("current", "member-a", AgentStatus::Running);
        for sid in ["current", "history", "ambiguous"] {
            current
                .session_history
                .push(gwt_agent::session::AgentSessionHistoryEntry {
                    agent_session_id: sid.to_owned(),
                    started_at: now(),
                });
        }
        current.save(&sessions_dir).unwrap();
        let mut predecessor = make_session("current", "member-a", AgentStatus::Stopped);
        predecessor.created_at = current.created_at - SignedDuration::seconds(1);
        predecessor.save(&sessions_dir).unwrap();
        // A second owner appears during account polling. The later session
        // view must see this ambiguity even with a successful first read.
        let ledger = gwt_agent::session_ledger::SessionLedgerRead::load(&sessions_dir).unwrap();
        assert_eq!(ledger.sessions().len(), 2);
        for session in [
            make_session("ambiguous", "member-b", AgentStatus::Stopped),
            make_session("stopped", "member-a", AgentStatus::Stopped),
            make_session("missing", "member-a", AgentStatus::Stopped),
        ] {
            session.save(&sessions_dir).unwrap();
        }
        for sid in ["current", "history", "ambiguous", "stopped", "unowned"] {
            let line = serde_json::json!({"timestamp": now().to_rfc3339(), "payload": {
                "type": "token_count", "info": {
                    "total_token_usage": {"input_tokens": 10, "output_tokens": 2},
                    "last_token_usage": {"input_tokens": 10, "output_tokens": 2}
                }
            }});
            std::fs::write(
                codex_home.join(format!("sessions/rollout-{sid}.jsonl")),
                line.to_string(),
            )
            .unwrap();
        }
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        let rows = collect_sessions(&config, &mut UsageCache::default(), Some(ledger), None);
        assert_eq!(
            rows.len(),
            6,
            "one row per certain conversation reference, including missing evidence"
        );
        let current_row = rows
            .iter()
            .find(|row| row.provider_session_id.as_deref() == Some("current"))
            .unwrap();
        assert!(current_row.active);
        assert_eq!(current_row.session_id, current.id);
        assert!(current_row.telemetry.is_some());
        assert_eq!(
            rows.iter()
                .filter(|row| row.provider_session_id.as_deref() == Some("current"))
                .count(),
            1,
            "a resumed member's conversation is measured exactly once on its newest Session"
        );
        assert_eq!(
            current_row.project_path,
            Some(dunce::canonicalize(home.path()).unwrap()),
            "usage paths must use the same canonical spelling as the project wire"
        );
        assert_eq!(current_row.agent_member_id.as_deref(), Some("member-a"));
        for sid in ["history", "stopped"] {
            let row = rows
                .iter()
                .find(|row| row.provider_session_id.as_deref() == Some(sid))
                .unwrap();
            assert!(!row.active);
            assert!(row.telemetry.is_some());
        }
        let ambiguous = rows
            .iter()
            .filter(|row| row.provider_session_id.as_deref() == Some("ambiguous"))
            .collect::<Vec<_>>();
        assert_eq!(ambiguous.len(), 2);
        assert!(ambiguous
            .iter()
            .all(|row| row.telemetry.is_none() && row.state == UsageState::NoData));
        let missing = rows
            .iter()
            .find(|row| row.provider_session_id.as_deref() == Some("missing"))
            .unwrap();
        assert_eq!(missing.state, UsageState::NoData);
        assert!(missing.telemetry.is_none());

        // work-slots AC-012: the link of a restore proves it is the same work,
        // also when its member is another one or not recorded at all.
        let mut before = make_session("restored", "member-gone", AgentStatus::Stopped);
        before.created_at = current.created_at - SignedDuration::seconds(2);
        let mut between = make_session("elsewhere", "member-a", AgentStatus::Stopped);
        between.restore_source_session_id = Some(before.id.clone());
        let mut after = make_session("restored", "member-b", AgentStatus::Stopped);
        after.agent_member_id = None;
        after.restore_source_session_id = Some(between.id.clone());
        for session in [&before, &between, &after] {
            session.save(&sessions_dir).unwrap();
        }
        std::fs::copy(
            codex_home.join("sessions/rollout-stopped.jsonl"),
            codex_home.join("sessions/rollout-restored.jsonl"),
        )
        .unwrap();
        let restored = |sessions: Vec<SessionUsage>| {
            sessions
                .into_iter()
                .filter(|row| row.provider_session_id.as_deref() == Some("restored"))
                .collect::<Vec<_>>()
        };
        let rows = restored(collect_sessions_at(
            &config,
            &mut UsageCache::default(),
            now(),
        ));
        assert_eq!(rows.len(), 1, "counted once");
        assert_eq!(rows[0].session_id, after.id);
        assert!(rows[0].telemetry.is_some());
        // A circle of links proves nothing.
        before.restore_source_session_id = Some(after.id.clone());
        before.save(&sessions_dir).unwrap();
        let rows = restored(collect_sessions_at(
            &config,
            &mut UsageCache::default(),
            now(),
        ));
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.telemetry.is_none()));
    }

    /// Issue #9052 (model-capability-mapping AC-011): Claude Code replaces a
    /// model the account cannot use by itself. The row names both models and
    /// the Session keeps them, also after the requested model returns.
    #[test]
    fn collect_sessions_shows_and_records_a_model_that_stands_in() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let claude_home = home.path().join("claude");
        let _claude =
            gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude_home);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let transcripts = claude_home.join("projects/project");
        std::fs::create_dir_all(&transcripts).unwrap();
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };

        let mut session = gwt_agent::Session::new(home.path(), "work", AgentId::ClaudeCode);
        session.agent_member_id = Some("member".into());
        session.agent_session_id = Some("conversation".into());
        session.model = Some("fable".into());
        session.status = AgentStatus::Running;
        session.save(&sessions_dir).unwrap();
        let observe = |model: &str| {
            let line = serde_json::json!({"type": "assistant", "timestamp": now().to_rfc3339(),
                "message": {"model": model, "usage": {"input_tokens": 1, "output_tokens": 1}}});
            std::fs::write(transcripts.join("conversation.jsonl"), line.to_string()).unwrap();
            let row = collect_sessions_at(&config, &mut UsageCache::default(), now()).remove(0);
            let path = sessions_dir.join(format!("{}.toml", session.id));
            let recorded = gwt_agent::Session::load(&path).unwrap();
            assert_eq!(recorded.model.as_deref(), Some("fable"));
            (row.substituted_for, recorded.model_substitution)
        };
        let stood_in = Some(gwt_agent::ModelSubstitution {
            requested: "fable".into(),
            used: Some("claude-opus-5-6".into()),
        });
        assert_eq!(observe("claude-fable-5-2"), (None, None));
        assert_eq!(
            observe("claude-opus-5-6"),
            (Some("fable".into()), stood_in.clone())
        );
        assert_eq!(observe("claude-fable-5-2"), (None, stood_in));

        // A downgrade is shown from the launch, before any measured turn.
        let mut lower = gwt_agent::Session::new(home.path(), "lower", AgentId::Codex);
        lower.model = Some("gpt-7-terra".into());
        lower.model_substitution = Some(gwt_agent::ModelSubstitution {
            requested: "astra".into(),
            used: lower.model.clone(),
        });
        lower.status = AgentStatus::Running;
        lower.save(&sessions_dir).unwrap();
        let rows = collect_sessions_at(&config, &mut UsageCache::default(), now());
        let row = rows.iter().find(|row| row.session_id == lower.id).unwrap();
        assert_eq!(row.substituted_for.as_deref(), Some("astra"));
    }

    #[test]
    fn collect_sessions_attributes_restored_pm_usage_to_registered_session() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let claude_home = home.path().join("claude");
        let _claude =
            gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude_home);
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&project);
        std::fs::create_dir_all(&worktree).unwrap();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let make_session = |path: &std::path::Path, sid: &str, status, age| {
            let mut session = gwt_agent::Session::new(path, "work", AgentId::ClaudeCode);
            session.project_state_root = Some(project.clone());
            session.agent_session_id = Some(sid.to_owned());
            session.status = status;
            session.created_at = now() + SignedDuration::seconds(age);
            session.updated_at = session.created_at;
            session
        };
        let current = make_session(&worktree, "pm-conversation", AgentStatus::Running, 0);
        for session in [
            current.clone(),
            make_session(&worktree, "pm-conversation", AgentStatus::Stopped, -1),
            make_session(&worktree, "pm-conversation", AgentStatus::Stopped, 1),
            make_session(&project, "ordinary-conversation", AgentStatus::Running, 0),
            make_session(&project, "ordinary-conversation", AgentStatus::Stopped, -1),
        ] {
            session.save(&sessions_dir).unwrap();
        }
        crate::pm_registry::save_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&project),
            &crate::pm_registry::PmPrefs {
                registration: Some(crate::pm_registry::PmRegistration {
                    session_id: current.id.clone(),
                    agent_id: "claude".into(),
                    worktree_path: worktree.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let transcripts = claude_home.join("projects/project");
        std::fs::create_dir_all(&transcripts).unwrap();
        let line = serde_json::json!({"type": "assistant", "timestamp": now().to_rfc3339(),
        "message": {"model": "claude-sonnet-4-5", "usage": {
            "input_tokens": 80, "output_tokens": 12,
            "cache_read_input_tokens": 40, "cache_creation_input_tokens": 5
        }}});
        for sid in ["pm-conversation", "ordinary-conversation"] {
            std::fs::write(transcripts.join(format!("{sid}.jsonl")), line.to_string()).unwrap();
        }
        let config = UsageConfig {
            codex_enabled: false,
            claude_account_enabled: false,
        };
        let identity_calls_before = CONFIRMED_IDENTITY_CALLS.get();
        let rows = collect_sessions_at(&config, &mut UsageCache::default(), now());
        assert_eq!(
            CONFIRMED_IDENTITY_CALLS.get() - identity_calls_before,
            5,
            "shared owner identities must be compared once per captured conversation group"
        );
        let pm = rows
            .iter()
            .filter(|row| row.provider_session_id.as_deref() == Some("pm-conversation"))
            .collect::<Vec<_>>();
        assert_eq!(
            pm.len(),
            1,
            "restored PM Sessions share one canonical PM identity"
        );
        assert_eq!(
            pm[0].session_id, current.id,
            "the registered PM wins over newer stopped history"
        );
        assert!(pm[0].active);
        assert_eq!(pm[0].state, UsageState::Ok);
        assert_eq!(pm[0].model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!((pm[0].input_tokens, pm[0].output_tokens), (80, 12));
        assert_eq!(
            (pm[0].cache_read_tokens, pm[0].cache_creation_tokens),
            (Some(40), Some(5))
        );
        assert!(pm[0]
            .telemetry
            .as_ref()
            .unwrap()
            .minute_buckets
            .iter()
            .any(|bucket| bucket.tokens == Some(137)));
        let ordinary = rows
            .iter()
            .filter(|row| row.provider_session_id.as_deref() == Some("ordinary-conversation"))
            .collect::<Vec<_>>();
        assert_eq!(ordinary.len(), 2);
        assert!(
            ordinary
                .iter()
                .all(|row| row.state == UsageState::NoData && row.telemetry.is_none()),
            "memberless ordinary work must remain ambiguous"
        );

        let foreign_project = home.path().join("foreign");
        std::fs::create_dir_all(&foreign_project).unwrap();
        let foreign_worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&foreign_project);
        std::fs::create_dir_all(&foreign_worktree).unwrap();
        let mut foreign = make_session(
            &foreign_worktree,
            "pm-conversation",
            AgentStatus::Stopped,
            -2,
        );
        foreign.project_state_root = Some(foreign_project);
        foreign.save(&sessions_dir).unwrap();
        let rows = collect_sessions_at(&config, &mut UsageCache::default(), now());
        assert!(
            rows.iter()
                .filter(|row| row.provider_session_id.as_deref() == Some("pm-conversation"))
                .all(|row| row.state == UsageState::NoData && row.telemetry.is_none()),
            "a different project's PM must not inherit the conversation"
        );
    }

    #[test]
    fn past_sessions_are_added_up_and_what_one_does_not_know_stays_unknown() {
        let project = PathBuf::from("/project");
        let telemetry = |input: Option<u64>| {
            serde_json::from_value::<SessionTelemetry>(serde_json::json!({
                "source": "codex_rollout", "quality": "measured", "observed_at": null,
                "today_tokens": input, "today_input_tokens": input,
                "today_cache_read_tokens": 1, "today_cache_creation_tokens": null,
                "today_output_tokens": 2, "minute_buckets": [],
            }))
            .unwrap()
        };
        let row = |conversation: &str, member: Option<&str>, active: bool| {
            let mut usage = codex::parse_codex_session(conversation, "");
            usage.session_id = format!("session-{conversation}");
            usage.provider_session_id = Some(conversation.into());
            usage.agent_member_id = member.map(str::to_owned);
            usage.project_path = Some(project.clone());
            usage.active = active;
            usage.state = UsageState::Ok;
            usage.input_tokens = 10;
            usage.output_tokens = 1;
            usage.cache_read_tokens = Some(5);
            usage.cache_creation_tokens = None;
            usage.telemetry = Some(telemetry(Some(3)));
            usage
        };
        let mut rows = vec![
            row("live", Some("ada"), true),
            row("a", Some("ada"), false),
            row("b", Some("ada"), false),
            // Counted already: the same conversation, and a running one.
            row("b", Some("ada"), false),
            row("live", Some("ada"), false),
            row("c", None, false),
        ];
        let totals = |rows: &[SessionUsage]| {
            let (active, polled, past) = split_past(rows.to_vec(), &HashSet::from(["live".into()]));
            assert_eq!((active.len(), polled.len()), (1, 0));
            past.0.into_values().collect::<Vec<_>>()
        };
        let found = totals(&rows);
        assert_eq!(found.len(), 2);
        // Two projects that name one conversation each keep their row of it.
        let mut shared = rows.clone();
        shared.push(row("b", Some("ada"), false));
        shared.last_mut().unwrap().project_path = Some(PathBuf::from("/second"));
        let shared = totals(&shared);
        assert_eq!(shared[..2], found[..]);
        assert_eq!(shared[2].input_tokens, 10);
        let (other, ada) = (&found[0], &found[1]);
        assert_eq!(other.input_tokens, 10);
        assert_eq!(ada.agent_member_id.as_deref(), Some("ada"));
        assert_eq!((ada.input_tokens, ada.output_tokens), (20, 2));
        assert_eq!(ada.cache_read_tokens, Some(10));
        assert_eq!(ada.cache_creation_tokens, None);
        assert_eq!(ada.state, UsageState::Ok);
        let today = ada.telemetry.as_ref().unwrap();
        assert_eq!(today.today_input_tokens, Some(6));
        assert_eq!(today.today_cache_read_tokens, Some(2));
        assert_eq!(today.today_cache_creation_tokens, None);
        assert_eq!(today.today_output_tokens, Some(4));

        // One conversation without a reading.
        rows[2].telemetry = None;
        rows[2].state = UsageState::NoData;
        let ada = totals(&rows).remove(1);
        assert_eq!(ada.state, UsageState::NoData);
        assert_eq!(ada.telemetry.as_ref().unwrap().today_input_tokens, None);
        rows[1].state = UsageState::Disabled;
        rows[1].telemetry = None;
        rows[2].telemetry = Some(telemetry(Some(3)));
        let ada = totals(&rows).remove(1);
        assert_eq!(ada.state, UsageState::Disabled);
        assert_eq!(ada.telemetry.as_ref().unwrap().today_input_tokens, None);
    }

    /// Issue #8121: past Sessions are not read on every poll, and one that ends
    /// joins them at once.
    #[tokio::test]
    async fn a_poll_reads_open_conversations_and_adds_the_known_past() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let claude_home = home.path().join("claude");
        let _codex =
            gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", home.path().join("codex"));
        let _claude =
            gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude_home);
        let transcripts = claude_home.join("projects/project");
        std::fs::create_dir_all(&transcripts).unwrap();
        let answer = |conversation: &str| {
            use std::io::Write;
            let line = serde_json::json!({"timestamp": now(), "type": "assistant",
                "message": {"usage": {"input_tokens": 10, "output_tokens": 1,
                    "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}});
            let path = transcripts.join(format!("{conversation}.jsonl"));
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            writeln!(file, "{line}").unwrap();
        };
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let session = |conversation: &str, status| {
            let mut session =
                gwt_agent::Session::new(home.path(), "work/past", AgentId::ClaudeCode);
            session.agent_session_id = Some(conversation.to_owned());
            session.agent_member_id = Some("ada".to_owned());
            session.status = status;
            session.save(&sessions_dir).unwrap();
            answer(conversation);
            session
        };
        session("ended", AgentStatus::Stopped);
        let mut open = session("open", AgentStatus::Running);

        let mut poller = Poller::default();
        let start = now();
        let mut poll_after = async |seconds, force| {
            let at = start + SignedDuration::seconds(seconds);
            let snapshot = poller.poll_once(at, force).await;
            let input = |active: bool| {
                snapshot
                    .sessions
                    .iter()
                    .filter(|row| row.active == active)
                    .map(|row| row.input_tokens)
                    .collect::<Vec<_>>()
            };
            (input(true), input(false))
        };
        assert_eq!(poll_after(0, false).await, (vec![10], vec![10]));

        // gwt runs neither, so only the open one is expected to go on.
        answer("open");
        answer("ended");
        assert_eq!(poll_after(30, false).await, (vec![20], vec![10]));
        let refreshed = poll_after(60, true).await;
        assert_eq!(refreshed, (vec![20], vec![20]), "a refresh");

        // Consumption and past Sessions are read from the same look.
        answer("ended");
        assert_eq!(poll_after(90, false).await, (vec![20], vec![20]));
        let due = 60 + CONSUMPTION_CACHE_SECS;
        assert_eq!(poll_after(due, false).await, (vec![20], vec![30]));

        open.status = AgentStatus::Stopped;
        open.save(&sessions_dir).unwrap();
        assert_eq!(poll_after(due + 30, false).await, (vec![], vec![50]));
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // isolated env must survive the worker's reads
    async fn complete_poll_collects_on_a_blocking_thread_and_keeps_its_cache() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        // The collector crosses threads; it installs this thread's overrides.
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _codex =
            gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", home.path().join("codex"));
        let _claude = gwt_core::test_support::ScopedEnvOverride::set(
            "CLAUDE_CONFIG_DIR",
            home.path().join("claude"),
        );
        let codex_home = home.path().join("codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("auth.json"),
            r#"{"tokens":{"account_id":"account-a"}}"#,
        )
        .unwrap();
        let project = home.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let calling_thread = std::thread::current().id();
        let (poller, first) = Poller::default()
            .poll_in_background(now(), false, vec![project.clone()])
            .await
            .unwrap();
        assert_ne!(poller.collection_thread, Some(calling_thread));
        // SPEC #7347: one default row per built-in agent.
        assert_eq!(
            first.accounts.len(),
            gwt_agent::builtin_agent_descriptors().len()
        );
        assert!(first.sessions.is_empty());
        // SPEC #7347 S4: each listed provider names its default account, so
        // the frontend needs no provider → account table.
        let defaults: Vec<_> = first
            .providers
            .iter()
            .map(|p| (p.provider, p.default_account_id.clone()))
            .collect();
        let expected: Vec<_> = sources::default_account_sources()
            .descriptors()
            .into_iter()
            .map(|p| (p.provider, Some(p.provider.agent_command().to_string())))
            .collect();
        assert_eq!(defaults, expected);
        let row = |provider| {
            first
                .accounts
                .iter()
                .find(|account| account.provider == provider)
                .unwrap()
        };
        assert_eq!(row(UsageProvider::ClaudeCode).state, UsageState::Disabled);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&project);
        let prefs = crate::scheduler::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(
            prefs.provider_quota_accounts["codex"].account_id,
            row(UsageProvider::Codex).account_id.as_deref().unwrap(),
            "the collection worker must persist the same account recovery observation"
        );
        let (poller, second) = poller
            .poll_in_background(now(), false, vec![project])
            .await
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(poller.last_consumption_at, Some(now()));
        assert_eq!(poller.transcripts.bytes_read(), 0);
    }

    fn now() -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_780_000_000, 0).unwrap()
    }

    /// provider-usage-and-rate-limits FR-055, AC-054: a person sees where a
    /// limit is going, and nothing that decides about limits does.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // isolated env must survive the worker's reads
    async fn a_forecast_reaches_the_screen_and_no_reader_of_the_limits() {
        use gwt_core::usage::{snapshot_store, UsageForecast};

        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex_home = home.path().join("codex");
        let _codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", &codex_home);
        let _claude = gwt_core::test_support::ScopedEnvOverride::set(
            "CLAUDE_CONFIG_DIR",
            home.path().join("claude"),
        );
        std::fs::create_dir_all(codex_home.join("sessions")).unwrap();
        std::fs::write(
            codex_home.join("auth.json"),
            r#"{"tokens":{"account_id":"account-a"}}"#,
        )
        .unwrap();
        // Three days into the week, 60 percent is used.
        let resets_at = (now() + SignedDuration::days(4)).timestamp();
        let event = serde_json::json!({"timestamp":now().to_rfc3339(), "type":"event_msg", "payload":{"type":"token_count", "rate_limits":{"primary":{"used_percent":60,"window_minutes":10080,"resets_at":resets_at}}}});
        std::fs::write(
            codex_home.join("sessions/rollout-fixture.jsonl"),
            event.to_string(),
        )
        .unwrap();
        let poller = || Poller {
            primary: AccountState {
                codex_auth_observed: true,
                codex_account_id: codex::read_auth_account_identity(&codex_home),
                codex_authenticated_at: Some(now() - SignedDuration::seconds(1)),
                ..Default::default()
            },
            ..Default::default()
        };
        let weekly = |accounts: &[ProviderUsage]| {
            let codex = accounts
                .iter()
                .find(|account| account.provider == UsageProvider::Codex)
                .unwrap();
            codex.windows[0].clone()
        };

        let (_, snapshot) = poller()
            .poll_in_background(now(), false, vec![])
            .await
            .unwrap();
        let limit = UsageForecast::Limit {
            at: now() + SignedDuration::days(2),
        };
        assert_eq!(weekly(&snapshot.accounts).forecast, Some(limit.clone()));
        assert_eq!(weekly(&monitor_rows(&snapshot.accounts)).forecast, None);
        let path = snapshot_store::provider_usage_snapshot_path();
        let published = snapshot_store::read_provider_usage_accounts(&path);
        assert_eq!(weekly(&published).forecast, None);
        assert_eq!(weekly(&published).used_percent, 60.0);

        // The next gwt goes on from what this one kept.
        let kept = std::fs::read(usage_pace_path()).unwrap();
        let (poller, again) = poller()
            .poll_in_background(now() + SignedDuration::seconds(30), false, vec![])
            .await
            .unwrap();
        assert_eq!(weekly(&again.accounts).forecast, Some(limit));
        assert!(poller.pace.is_some());
        assert_eq!(std::fs::read(usage_pace_path()).unwrap(), kept);
    }

    #[test]
    fn credits_only_cache_survives_cooldown_and_failed_refresh() {
        let mut good = ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Ok);
        good.fetched_at = Some(now());
        good.extra_usage = Some(
            serde_json::from_value(serde_json::json!({
                "is_enabled":true, "monthly_limit":100, "used_credits":25,
                "utilization":25, "currency":"USD"
            }))
            .unwrap(),
        );
        let fail = ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::NoData);
        assert_eq!(
            serve_cached_or(&Some(good.clone()), now(), fail.clone()),
            good
        );
        let stale = serve_stale_cached_or(&Some(good.clone()), now(), fail);
        assert_eq!(stale.extra_usage, good.extra_usage);
        assert_eq!(stale.state, UsageState::Stale { age_secs: 0 });
    }

    #[test]
    fn serve_cached_keeps_last_good_on_failure() {
        let when = now();
        let good = ProviderUsage {
            provider: UsageProvider::ClaudeCode,
            pool_account_id: None,
            last_limit: None,
            account_id: None,
            account_label: Some("claude@example.com".into()),
            plan: Some("max".into()),
            extra_usage: None,
            credits: None,
            windows: vec![gwt_core::usage::UsageWindow::new(
                WindowKind::FiveHour,
                19.0,
                None,
            )],
            limit_reached: false,
            state: UsageState::Ok,
            fetched_at: Some(when),
        };
        let fail = ProviderUsage::degraded(
            UsageProvider::ClaudeCode,
            UsageState::Unavailable {
                reason: "rate limited (429)".into(),
            },
        );
        // A transient failure must not wipe a usable cached value.
        let served = serve_stale_cached_or(&Some(good), when, fail.clone());
        assert!(!served.windows.is_empty());
        assert_eq!(served.account_label.as_deref(), Some("claude@example.com"));
        assert_eq!(served.plan.as_deref(), Some("max"));
        assert_eq!(served.state, UsageState::Stale { age_secs: 0 });
        // No cache → fallback is returned.
        let served2 = serve_stale_cached_or(&None, when, fail);
        assert!(served2.windows.is_empty());
        assert!(matches!(served2.state, UsageState::Unavailable { .. }));
    }

    #[test]
    fn provider_mapping_scopes_to_codex_and_claude() {
        assert_eq!(
            session_provider(&AgentId::Codex),
            Some(UsageProvider::Codex)
        );
        assert_eq!(
            session_provider(&AgentId::ClaudeCode),
            Some(UsageProvider::ClaudeCode)
        );
        assert_eq!(session_provider(&AgentId::Custom("foo".into())), None);
    }

    #[test]
    fn active_status_excludes_stopped_and_unknown() {
        assert!(is_active_status(AgentStatus::Running));
        assert!(is_active_status(AgentStatus::WaitingInput));
        assert!(!is_active_status(AgentStatus::Stopped));
        assert!(!is_active_status(AgentStatus::Unknown));
    }

    #[test]
    fn repeated_collection_skips_preferences_and_caches_bad_sessions() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tracing_subscriber::prelude::*;

        struct Warnings(Arc<AtomicUsize>);
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                if *event.metadata().level() == tracing::Level::WARN
                    && event.metadata().target().starts_with("gwt_agent::session")
                {
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("display.toml"), "display_mode = 'grid'").unwrap();
        std::fs::write(sessions.join("broken.toml"), "id = [").unwrap();
        gwt_agent::Session::new(home.path(), "work/valid", AgentId::Codex)
            .save(&sessions)
            .unwrap();
        let warnings = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry().with(Warnings(warnings.clone()));
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..2 {
                collect_sessions(
                    &UsageConfig {
                        codex_enabled: false,
                        claude_account_enabled: false,
                    },
                    &mut UsageCache::default(),
                    None,
                    None,
                );
            }
        });
        assert_eq!(
            warnings.load(Ordering::Relaxed),
            1,
            "only the first bad Session read warns"
        );
    }

    #[test]
    fn codex_lost_credentials_discard_previous_account_usage() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", home.path());
        std::fs::create_dir(home.path().join("sessions")).unwrap();
        std::fs::write(
            home.path().join("auth.json"),
            r#"{"tokens":{"account_id":"account-a"}}"#,
        )
        .unwrap();
        let event = serde_json::json!({"timestamp":now().to_rfc3339(), "type":"event_msg", "payload":{"type":"token_count", "rate_limits":{"primary":{"used_percent":100,"window_minutes":300,"resets_at":1780003600}}}});
        std::fs::write(
            home.path().join("sessions/rollout-fixture.jsonl"),
            event.to_string(),
        )
        .unwrap();
        let mut poller = Poller {
            primary: AccountState {
                codex_auth_observed: true,
                codex_account_id: codex::read_auth_account_identity(home.path()),
                codex_authenticated_at: Some(now() - SignedDuration::seconds(1)),
                ..Default::default()
            },
            ..Default::default()
        };
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        assert!(!poller
            .codex_account(&config, now(), false)
            .windows
            .is_empty());
        std::fs::remove_file(home.path().join("auth.json")).unwrap();
        let lost = poller.codex_account(&config, now(), false);
        assert!(lost.windows.is_empty());
        assert!(lost.account_id.is_none());
    }

    // Issue #7841 T-301: account homes share one `sessions/` directory, so
    // FR-057: with old numbers, or once a limit has started again, Codex
    // itself is asked, no more often than the pause between two asks.
    #[test]
    fn a_codex_row_with_old_numbers_is_what_codex_says_now() {
        thread_local!(static ASKED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        fn answers(_: &std::path::Path) -> Option<codex::CodexAccount> {
            ASKED.set(ASKED.get() + 1);
            codex::parse_answered_limits(&serde_json::json!({"rateLimits":{"planType":"pro",
                "primary":{"usedPercent":3,"windowDurationMins":300,"resetsAt":1780018000}}}))
        }
        fn silent(_: &std::path::Path) -> Option<codex::CodexAccount> {
            ASKED.set(ASKED.get() + 1);
            None
        }
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("sessions")).unwrap();
        let sign_in = |account: &str| {
            std::fs::write(
                home.path().join("auth.json"),
                format!(r#"{{"tokens":{{"account_id":"{account}"}}}}"#),
            )
            .unwrap();
        };
        sign_in("account-a");
        let wrote = |used: u32, at: UtcTimestamp, resets_at: i64| {
            let event = serde_json::json!({"timestamp":at.to_rfc3339(), "type":"event_msg",
                "payload":{"type":"token_count", "rate_limits":{"primary":{"used_percent":used,
                "window_minutes":300,"resets_at":resets_at}}}});
            std::fs::write(
                home.path()
                    .join("sessions/rollout-2026-11-24T01-00-00-one.jsonl"),
                event.to_string(),
            )
            .unwrap();
        };
        let mut state = AccountState {
            codex_auth_observed: true,
            codex_account_id: codex::read_auth_account_identity(home.path()),
            codex_authenticated_at: Some(now() - SignedDuration::hours(9)),
            ..Default::default()
        };
        let mut row = |ask: AskCodex, seconds: i64, force: bool| {
            let at = now() + SignedDuration::seconds(seconds);
            let mut transcripts = UsageCache::default();
            let row = codex_row(
                &mut transcripts,
                &mut state,
                home.path(),
                |_, _| true,
                ask,
                at,
                force,
            )
            .0;
            let used = row.windows.first().map(|window| window.used_percent);
            (
                used,
                row.fetched_at.map(|read| (at - read).whole_seconds()),
                ASKED.take(),
            )
        };
        let later = now().timestamp() + 3600;

        // A session has just written: nothing to ask.
        wrote(40, now(), later);
        assert_eq!(row(answers, 60, false), (Some(40.0), Some(60), 0));
        // It stopped. When Codex does not answer, what it wrote stays, with
        // its time, and Codex is left alone for a while.
        assert_eq!(row(silent, 200, false), (Some(40.0), Some(200), 1));
        assert_eq!(row(answers, 300, false), (Some(40.0), Some(300), 0));
        assert_eq!(row(answers, 380, false), (Some(3.0), Some(0), 1));
        // The answer is kept until it is old too.
        assert_eq!(row(answers, 500, false), (Some(3.0), Some(120), 0));
        assert_eq!(row(answers, 560, false), (Some(3.0), Some(0), 1));
        // A person who asks does not wait.
        assert_eq!(row(answers, 570, true), (Some(3.0), Some(0), 1));
        // A session runs again, and its limit starts again under it.
        wrote(
            50,
            now() + SignedDuration::seconds(800),
            now().timestamp() + 830,
        );
        assert_eq!(row(answers, 820, false), (Some(50.0), Some(20), 0));
        assert_eq!(row(answers, 840, false), (Some(3.0), Some(0), 1));

        // Somebody else signed in: the answer was not about them.
        sign_in("account-b");
        assert_eq!(row(silent, 850, false), (None, None, 1));
        std::fs::remove_file(home.path().join("auth.json")).unwrap();
        assert_eq!(row(answers, 2000, true), (None, None, 0));
    }

    // each Codex pool account reads only the conversations it ran, and the
    // default home's row no longer counts another account's conversations.
    #[test]
    fn each_codex_account_reads_only_its_own_conversations() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let default_home = root.path().join("codex");
        let added_home = root.path().join("accounts/codex/codex-2");
        let _codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", &default_home);
        let sessions = default_home.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&added_home).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&sessions, added_home.join("sessions")).unwrap();
        #[cfg(not(unix))]
        std::fs::create_dir_all(added_home.join("sessions")).unwrap();
        for (home, account) in [(&default_home, "account-a"), (&added_home, "account-b")] {
            std::fs::write(
                home.join("auth.json"),
                format!(r#"{{"tokens":{{"account_id":"{account}"}}}}"#),
            )
            .unwrap();
        }
        let own = "019a1b2c-3d4e-7f60-8a9b-000000000001";
        let other = "019a1b2c-3d4e-7f60-8a9b-000000000002";
        for (id, used, dir) in [(own, 40, &sessions), (other, 90, &sessions)] {
            let event = serde_json::json!({"timestamp":now().to_rfc3339(), "type":"event_msg",
                "payload":{"type":"token_count", "rate_limits":{"primary":{"used_percent":used,
                "window_minutes":300,"resets_at":1780003600}}}});
            std::fs::write(
                dir.join(format!("rollout-2026-11-24T01-00-00-{id}.jsonl")),
                event.to_string(),
            )
            .unwrap();
        }
        #[cfg(not(unix))]
        std::fs::copy(
            sessions.join(format!("rollout-2026-11-24T01-00-00-{other}.jsonl")),
            added_home.join(format!(
                "sessions/rollout-2026-11-24T01-00-00-{other}.jsonl"
            )),
        )
        .unwrap();
        let mut store = crate::execution_environments::Store::default();
        store.register_account("codex");
        store.accounts.push(crate::execution_environments::Account {
            id: "codex-2".into(),
            tool: "codex".into(),
            name: "Codex 2".into(),
            credential_home: Some(added_home.display().to_string()),
            added_at: None,
            origin: None,
            sign_in_identity: None,
            api_key_end: None,
            added_on_phone: None,
        });
        let state = || AccountState {
            codex_auth_observed: true,
            codex_authenticated_at: Some(now() - SignedDuration::seconds(1)),
            ..Default::default()
        };
        let mut poller = Poller {
            primary: AccountState {
                codex_account_id: codex::read_auth_account_identity(&default_home),
                ..state()
            },
            pool: HashMap::from([(
                "codex-2".to_string(),
                AccountState {
                    codex_account_id: codex::read_auth_account_identity(&added_home),
                    ..state()
                },
            )]),
            codex_owners: HashMap::from([(
                other.to_string(),
                vec![(now(), Some("codex-2".to_string()))],
            )]),
            ..Default::default()
        };
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        let default_row = poller.codex_account(&config, now(), false);
        assert_eq!(default_row.windows[0].used_percent, 40.0);
        let rows = poller.pool_accounts(&config, &store, now(), false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pool_account_id.as_deref(), Some("codex-2"));
        assert_eq!(rows[0].windows[0].used_percent, 90.0);
        assert_ne!(rows[0].account_id, default_row.account_id);

        // A conversation goes on from the first account, at its limit, to the
        // second and back: each reads what was said while it ran.
        let ago = |seconds| now() - SignedDuration::seconds(seconds);
        let said = |used, at: UtcTimestamp, resets_at| {
            format!(
                "{}\n",
                serde_json::json!({"timestamp":at.to_rfc3339(), "type":"event_msg",
                    "payload":{"type":"token_count", "rate_limits":{"primary":{"used_percent":used,
                    "window_minutes":300,"resets_at":resets_at}}}})
            )
        };
        let moved = "019a1b2c-3d4e-7f60-8a9b-000000000003";
        for state in [&mut poller.primary, poller.pool.get_mut("codex-2").unwrap()] {
            state.codex_authenticated_at = Some(ago(3600));
        }
        let ran = |from, home: Option<&std::path::Path>| {
            let mut session = gwt_agent::Session::new("/work", "work/a", AgentId::Codex);
            session.agent_session_id = Some(moved.to_string());
            session.created_at = from;
            session.execution_account = Some(gwt_agent::ExecutionAccount {
                account_id: if home.is_some() { "codex-2" } else { "codex" }.to_string(),
                env_key: "CODEX_HOME".to_string(),
                credential_home: home.map(|home| home.display().to_string()),
                owner_identity: None,
            });
            Arc::new(session)
        };
        let mut runs = vec![ran(ago(600), None), ran(ago(300), Some(&added_home))];
        let mut transcript = said(100, ago(400), 1780003600) + &said(100, ago(350), 1780003602);
        let mut read = |transcript: &str, runs: &[Arc<gwt_agent::Session>]| {
            for home in [&default_home, &added_home] {
                std::fs::write(
                    home.join(format!(
                        "sessions/rollout-2026-11-24T02-00-00-{moved}.jsonl"
                    )),
                    transcript,
                )
                .unwrap();
                for id in [own, other] {
                    let name = format!("sessions/rollout-2026-11-24T01-00-00-{id}.jsonl");
                    let _ = std::fs::remove_file(home.join(name));
                }
            }
            poller.codex_owners = codex_owners(runs);
            poller.transcripts.begin_poll();
            let first = poller.codex_account(&config, now(), false);
            let second = poller
                .pool_accounts(&config, &store, now(), false)
                .remove(0);
            [first, second].map(|row| {
                let used = row.windows.first().map(|window| window.used_percent);
                (used, row.fetched_at)
            })
        };
        let at_its_limit = (Some(100.0), Some(ago(350)));
        assert_eq!(read(&transcript, &runs), [at_its_limit, (None, None)]);
        transcript += &said(3, ago(200), 1780009000);
        let second = (Some(3.0), Some(ago(200)));
        assert_eq!(read(&transcript, &runs), [at_its_limit, second]);
        runs.push(ran(ago(100), None));
        transcript += &said(1, ago(50), 1780020000);
        let back = (Some(1.0), Some(ago(50)));
        assert_eq!(read(&transcript, &runs), [back, second]);

        // gwt started again, and opened the conversation of the first account
        // under its own Session on the second.
        let mut opened = gwt_agent::Session::clone(&ran(ago(300), Some(&added_home)));
        opened.account_switches.push(gwt_agent::AccountSwitch {
            from: "codex".into(),
            to: "codex-2".into(),
            reason: gwt_agent::AccountSwitchReason::Manual,
            at: ago(300),
        });
        let transcript = said(100, ago(400), 1780003600) + &said(100, ago(350), 1780003602);
        assert_eq!(
            read(&transcript, &[Arc::new(opened)]),
            [at_its_limit, (None, None)]
        );
    }

    // Issue #7841 AC-2: pool accounts of tools without an official usage
    // source say so; the default homes stay the rows Issues reads. SPEC #7347:
    // the default homes' rows come from the source registry, so the pool adds
    // only the accounts with a home of their own.
    #[test]
    fn tools_without_a_usage_source_report_unknown_and_issues_reads_the_default_rows() {
        let mut store = crate::execution_environments::Store::default();
        for tool in ["claude", "grok", "gh", "agy"] {
            store.register_account(tool);
        }
        for (id, tool, home) in [
            ("claude-2", "claude", "/nonexistent/claude-2"),
            ("grok-2", "grok", "/nonexistent/grok-2"),
        ] {
            store.accounts.push(crate::execution_environments::Account {
                id: id.into(),
                tool: tool.into(),
                name: id.into(),
                credential_home: Some(home.into()),
                added_at: None,
                origin: None,
                sign_in_identity: None,
                api_key_end: None,
                added_on_phone: None,
            });
        }
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        let rows = Poller::default().pool_accounts(&config, &store, now(), false);
        let keys: Vec<_> = rows
            .iter()
            .map(|row| (row.provider, row.pool_account(), row.state.clone()))
            .collect();
        let unknown = || UsageState::Unknown {
            reason: NO_OFFICIAL_USAGE_SOURCE.to_string(),
        };
        assert_eq!(
            keys,
            [
                (UsageProvider::ClaudeCode, "claude-2", UsageState::Disabled),
                (UsageProvider::GrokBuild, "grok-2", unknown()),
            ]
        );

        let mut all = vec![
            ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Disabled),
            ProviderUsage::degraded(UsageProvider::Codex, UsageState::NoData),
            ProviderUsage::degraded(UsageProvider::GrokBuild, unknown()),
        ];
        all.extend(rows);
        let monitored = monitor_rows(&all);
        assert_eq!(monitored, all[..2]);
    }

    #[test]
    fn codex_disabled_yields_disabled_state() {
        let mut poller = Poller::default();
        let config = UsageConfig {
            codex_enabled: false,
            claude_account_enabled: false,
        };
        let account = poller.codex_account(&config, now(), false);
        assert_eq!(account.provider, UsageProvider::Codex);
        assert_eq!(account.state, UsageState::Disabled);
    }

    #[test]
    fn claude_disabled_yields_disabled_state() {
        let mut poller = Poller::default();
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        let account = poller.claude_account(&config, now(), false);
        assert_eq!(account.provider, UsageProvider::ClaudeCode);
        assert_eq!(account.state, UsageState::Disabled);
        // Claude Code was not started for it.
        assert!(poller.primary.last_claude_fetch.is_none());
    }

    const PLAN_ANSWER: &str = r#"{"type":"assistant","usage_report":{"rate_limits":{"limits":[
        {"kind":"weekly_all","percent":41,"resets_at":"2027-01-02T00:00:00Z"},
        {"kind":"weekly_scoped","percent":62,"resets_at":"2027-01-02T00:00:00Z",
         "scope":{"model":{"display_name":"Fable"}}}]}}}"#;

    fn one_line(answer: &str) -> Option<String> {
        Some(answer.replace('\n', ""))
    }

    /// A Claude Code on a plan, with these limits.
    const ON_A_PLAN: AskClaude = AskClaude {
        version: || Ok(claude::TELLS_USAGE_SINCE),
        usage: |_| one_line(PLAN_ANSWER),
        plan: |_| Some("max".into()),
    };

    fn sign_in_as(home: &std::path::Path, account: &str) {
        std::fs::write(
            home.join(".claude.json"),
            serde_json::json!({"oauthAccount": {"accountUuid": account}}).to_string(),
        )
        .unwrap();
    }

    fn ask_row(
        state: &mut AccountState,
        home: &std::path::Path,
        ask: &AskClaude,
        at: UtcTimestamp,
    ) -> ProviderUsage {
        claude_row(state, &mut true, home, Some(home), ask, at, false).0
    }

    // FR-004, FR-027: the row is what Claude Code said, with the time it said
    // it. A later answer without numbers keeps it, as an old one.
    #[test]
    fn a_claude_row_is_what_claude_code_said_and_when() {
        let home = tempfile::tempdir().unwrap();
        sign_in_as(home.path(), "account-a");
        let mut state = AccountState::default();
        let read = ask_row(&mut state, home.path(), &ON_A_PLAN, now());
        assert_eq!(read.state, UsageState::Ok);
        assert_eq!(read.plan.as_deref(), Some("max"));
        assert_eq!(read.fetched_at, Some(now()));
        assert!(read.account_id.is_some());
        let limits: Vec<_> = read
            .windows
            .iter()
            .map(|window| (window.kind, window.used_percent))
            .collect();
        assert_eq!(
            limits,
            [(WindowKind::Weekly, 41.0), (WindowKind::FableWeekly, 62.0)]
        );

        let silent = AskClaude {
            usage: |_| None,
            ..ON_A_PLAN
        };
        // Not asked again within the floor.
        let soon = now() + SignedDuration::seconds(60);
        assert_eq!(ask_row(&mut state, home.path(), &silent, soon), read);
        let later = now() + SignedDuration::seconds(180);
        for ask in [
            silent,
            AskClaude {
                usage: |_| one_line(r#"{"type":"assistant","usage_report":{"rate_limits":null}}"#),
                ..ON_A_PLAN
            },
        ] {
            state.last_claude_fetch = Some(now());
            let kept = ask_row(&mut state, home.path(), &ask, later);
            assert_eq!(kept.windows, read.windows);
            assert_eq!(kept.fetched_at, Some(now()));
            assert_eq!(kept.state, UsageState::Stale { age_secs: 180 });
        }
    }

    // FR-039: neither a sign-in as someone else nor a sign-out shows the
    // numbers of the account before.
    #[test]
    fn a_claude_row_never_shows_another_accounts_numbers() {
        let home = tempfile::tempdir().unwrap();
        sign_in_as(home.path(), "account-a");
        let mut state = AccountState::default();
        ask_row(&mut state, home.path(), &ON_A_PLAN, now());
        sign_in_as(home.path(), "account-b");
        let soon = now() + SignedDuration::seconds(1);
        let other = ask_row(&mut state, home.path(), &ON_A_PLAN, soon);
        assert!(other.windows.is_empty());
        assert_eq!(state.last_claude_fetch, Some(now()), "the floor holds");
        assert!(state.cached_claude.is_none() && state.claude_plan.is_none());

        // Signed in as someone else while Claude Code was answering.
        let later = now() + SignedDuration::seconds(180);
        let switched = AskClaude {
            usage: |home| {
                sign_in_as(home.unwrap(), "account-c");
                one_line(PLAN_ANSWER)
            },
            ..ON_A_PLAN
        };
        let row = ask_row(&mut state, home.path(), &switched, later);
        assert!(row.windows.is_empty());
        assert!(state.cached_claude.is_none());

        // Paid for by use from now on, or signed out: no plan to speak of.
        let later = later + SignedDuration::seconds(180);
        ask_row(&mut state, home.path(), &ON_A_PLAN, later);
        assert!(state.cached_claude.is_some());
        let no_plan = AskClaude {
            usage: |_| one_line(r#"{"type":"assistant"}"#),
            ..ON_A_PLAN
        };
        let later = later + SignedDuration::seconds(180);
        let row = ask_row(&mut state, home.path(), &no_plan, later);
        assert!(row.windows.is_empty());
        assert!(matches!(row.state, UsageState::Unavailable { .. }));
        assert!(state.cached_claude.is_none());
    }

    #[test]
    fn a_claude_code_that_tells_no_numbers_is_not_asked() {
        let home = tempfile::tempdir().unwrap();
        let old = AskClaude {
            version: || Ok(semver::Version::new(2, 1, 272)),
            usage: |_| panic!("must not be asked"),
            plan: |_| panic!("must not be asked"),
        };
        let mut tells = false;
        let mut state = AccountState::default();
        let (row, _) = claude_row(
            &mut state,
            &mut tells,
            home.path(),
            None,
            &old,
            now(),
            false,
        );
        assert!(
            matches!(&row.state, UsageState::Unavailable { reason }
                if reason.contains("2.1.272") && reason.contains("2.1.273")),
            "{row:?}"
        );
        assert!(!tells);
    }

    #[cfg(windows)]
    #[test]
    fn usage_poller_does_not_start_a_real_bun_global_placeholder_fixture_without_safe_target() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().expect("tempdir");
        let fixture =
            gwt_core::test_support::WindowsBunClaudeFixture::create(temp.path(), "2.1.210")
                .expect("create real Windows Bun fixture");
        fixture
            .remove_safe_targets()
            .expect("remove safe redirect targets");
        let claude_home = temp.path().join("claude-home");
        std::fs::create_dir_all(&claude_home).expect("create Claude home");
        let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", &fixture.bun_bin);
        let _path_ext =
            gwt_core::test_support::ScopedEnvOverride::set("PATHEXT", ".COM;.EXE;.BAT;.CMD");
        let _profile =
            gwt_core::test_support::ScopedEnvOverride::set("USERPROFILE", &fixture.profile);
        let _claude_home =
            gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude_home);
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: true,
        };
        let mut poller = Poller::default();

        let account = poller.claude_account(&config, now(), false);

        assert!(matches!(
            account.state,
            UsageState::Unavailable { ref reason }
                if reason.contains("Claude version probe unavailable")
                    && reason.contains("native-binary placeholder")
        ));
        assert!(poller.primary.last_claude_fetch.is_some());
        assert!(!poller.claude_tells_usage);
    }

    fn account_with_weekly_reset(
        provider: UsageProvider,
        reset: Option<UtcTimestamp>,
    ) -> ProviderUsage {
        let kind = if reset.is_some() {
            WindowKind::Weekly
        } else {
            WindowKind::FiveHour
        };
        ProviderUsage {
            provider,
            pool_account_id: None,
            last_limit: None,
            account_id: None,
            account_label: None,
            plan: None,
            extra_usage: None,
            credits: None,
            windows: vec![gwt_core::usage::UsageWindow::new(kind, 10.0, reset)],
            limit_reached: false,
            state: UsageState::Ok,
            fetched_at: Some(now()),
        }
    }

    #[test]
    fn week_start_uses_weekly_reset_minus_seven_days() {
        let reset = now() + SignedDuration::days(2);
        let accounts = vec![account_with_weekly_reset(UsageProvider::Codex, Some(reset))];
        let ws = week_start_for(&accounts, UsageProvider::Codex, now());
        assert_eq!(ws, reset - SignedDuration::days(7));
    }

    #[test]
    fn week_start_falls_back_to_rolling_window() {
        // Provider absent from the snapshot → rolling 7-day fallback.
        let accounts = vec![account_with_weekly_reset(UsageProvider::Codex, Some(now()))];
        let fb = week_start_for(&accounts, UsageProvider::ClaudeCode, now());
        assert_eq!(fb, now() - SignedDuration::days(7));
        // Provider present but with no Weekly window → same fallback.
        let no_weekly = vec![account_with_weekly_reset(UsageProvider::Codex, None)];
        let fb2 = week_start_for(&no_weekly, UsageProvider::Codex, now());
        assert_eq!(fb2, now() - SignedDuration::days(7));
    }

    /// provider-usage-and-rate-limits AC-048.
    #[test]
    fn consumption_adds_up_every_claude_account() {
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let line = |id: &str, output: u64| {
            serde_json::json!({
                "type": "assistant", "timestamp": now(), "requestId": id,
                "message": {"id": id, "usage": {
                    "input_tokens": 10, "output_tokens": output,
                    "cache_read_input_tokens": 9_000, "cache_creation_input_tokens": 5
                }}
            })
            .to_string()
                + "\n"
        };
        let talk = |home: &std::path::Path, text: String| {
            let project = home.join("projects/project");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(project.join("one.jsonl"), text).unwrap();
        };
        let default = dir.path().join(".claude");
        talk(&default, line("a", 1));
        let _claude = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &default);
        let mut store = crate::execution_environments::Store::default();
        let config = UsageConfig {
            codex_enabled: false,
            ..UsageConfig::default()
        };
        let mut poller = Poller::default();
        let mut today = |store: &_| {
            poller.transcripts.begin_poll();
            let rows = poller.consumption(&config, store, &[], now(), true);
            poller.transcripts.end_poll();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].today, rows[0].this_week);
            (rows[0].today.input, rows[0].today.output)
        };
        assert_eq!(today(&store), (10, 1));

        // The added account went on with a copy of the first conversation. A
        // home that is not the account's own is never read.
        let added = crate::account_homes::prepare("claude", "claude-2").unwrap();
        talk(&added, line("a", 1) + &line("b", 100));
        let elsewhere = dir.path().join("elsewhere");
        talk(&elsewhere, line("c", 1_000));
        for (id, home) in [("claude-2", &added), ("claude-3", &elsewhere)] {
            store.accounts.push(crate::execution_environments::Account {
                id: id.into(),
                tool: "claude".into(),
                name: id.into(),
                credential_home: Some(home.display().to_string()),
                added_at: None,
                origin: None,
                sign_in_identity: None,
                api_key_end: None,
                added_on_phone: None,
            });
        }
        assert_eq!(today(&store), (20, 101));
    }

    /// multi-account-pool-proxy AC-008: Grok's own logs, and no row without any.
    #[test]
    fn consumption_reads_what_grok_used_from_its_own_logs() {
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let grok = dir.path().join(".grok");
        let _grok = gwt_core::test_support::ScopedEnvOverride::set("GROK_HOME", &grok);
        let config = UsageConfig {
            codex_enabled: false,
            ..UsageConfig::default()
        };
        let mut poller = Poller::default();
        let mut used = || {
            poller.transcripts.begin_poll();
            let rows = poller.consumption(&config, &Default::default(), &[], now(), true);
            poller.transcripts.end_poll();
            rows.into_iter()
                .find(|row| row.provider == UsageProvider::GrokBuild)
                .map(|row| (row.today.input, row.today.cached, row.today.output))
        };
        assert_eq!(used(), None);
        let session = grok.join("sessions/%2Frepo/s-1");
        std::fs::create_dir_all(&session).unwrap();
        let turn = serde_json::json!({"timestamp": now().timestamp(), "params": {"update": {
            "sessionUpdate": "turn_completed", "prompt_id": "p-1",
            "usage": {"inputTokens": 100, "cachedReadTokens": 40, "outputTokens": 7}}}});
        std::fs::write(session.join("updates.jsonl"), format!("{turn}\n")).unwrap();
        assert_eq!(used(), Some((60, 40, 7)));
    }

    #[test]
    fn consumption_serves_cache_when_not_due() {
        let mut poller = Poller::default();
        let cached = vec![ProviderConsumption::empty(UsageProvider::Codex, now())];
        poller.cached_consumption = cached.clone();
        poller.last_consumption_at = Some(now());
        let config = UsageConfig {
            codex_enabled: true,
            claude_account_enabled: false,
        };
        // Not forced and within the cache window → returns the cached value
        // untouched without scanning the filesystem.
        let out = poller.consumption(&config, &Default::default(), &[], now(), false);
        assert_eq!(out, cached);
    }

    /// tools-and-accounts FR-044: a plan of Z.ai is read like the others, its
    /// last answer outlives a failure, and a key without a plan says so.
    #[test]
    fn a_key_of_zai_says_what_is_left_of_its_plan() {
        use std::io::{BufRead, BufReader, Write};

        struct Keys;
        impl SecretStore for Keys {
            fn put(&self, _: &str, _: &str) -> Result<(), String> {
                unreachable!("nothing is saved")
            }
            fn get(&self, name: &str) -> Result<Option<String>, String> {
                Ok(Some(format!("sk-of-{name}")))
            }
            fn delete(&self, _: &str) -> Result<(), String> {
                unreachable!("nothing is deleted")
            }
        }
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let file = gwt_core::paths::gwt_home().join("machine-state/model-servers.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let row = |id: &str, company: &str| serde_json::json!({"id": id, "name": id, "company": company, "key_end": "1234"});
        let saved = serde_json::json!({"schema_version": 1, "servers": [
            row("plan", "zai"), row("no-plan", "zai"), row("other", "deepseek")]});
        std::fs::write(&file, saved.to_string()).unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (asked, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Each key once, and the plan again after its limits changed.
            for (count, stream) in listener.incoming().flatten().enumerate() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while reader.read_line(&mut head).unwrap() > 2 {}
                let of_plan = head.contains("sk-of-plan");
                asked.send(head).unwrap();
                let body = match of_plan {
                    true => {
                        r#"{"success":true,"data":{"level":"pro","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":40,"nextResetTime":1798536725000}]}}"#
                    }
                    false => r#"{"success":false,"msg":"no coding plan"}"#,
                };
                let status = if count < 2 { "200 OK" } else { "503 Busy" };
                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        model_servers::QUOTA_URL.set(Some(format!("http://{address}/quota")));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut poller = Poller::default();
        let mut poll = |at| runtime.block_on(poller.company_plans(&Keys, at, false));

        let first = now();
        let rows = poll(first);
        let ids: Vec<_> = rows.iter().map(ProviderUsage::pool_account).collect();
        assert_eq!(ids, ["plan", "no-plan"], "DeepSeek has no plans");
        assert_eq!(rows[0].windows[0].used_percent, 40.0);
        assert_eq!(rows[0].plan.as_deref(), Some("pro"));
        assert!(matches!(rows[1].state, UsageState::Unknown { .. }));
        let head = requests.recv().unwrap().to_ascii_lowercase();
        assert!(head.contains("authorization: sk-of-plan\r\n"), "{head}");
        assert_eq!(monitor_rows(&rows), rows);

        requests.recv().unwrap();
        poll(first + SignedDuration::seconds(30));
        assert!(requests.try_recv().is_err(), "asked only every few minutes");
        let later = poll(first + SignedDuration::seconds(200));
        assert_eq!(later[0].windows[0].used_percent, 40.0);
        assert!(matches!(later[0].state, UsageState::Stale { .. }));
        model_servers::QUOTA_URL.set(None);
    }
}
