//! Background provider-usage updates for the open windows (SPEC-2970).
//!
//! Runs as a tokio task for the lifetime of the GUI process but only does work
//! while at least one browser client is connected (FR-007). Each tick it asks
//! for a [`UsageSnapshot`] and sends it to the open windows as
//! [`BackendEvent::ProviderUsage`].

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{ProviderUsage, SessionTelemetry, SessionUsage, UsageSnapshot, UsageState};
use tokio::sync::Notify;
use tokio::time::{interval, MissedTickBehavior};

use crate::app_runtime::ClientScope;
use crate::embedded_server::ClientHub;
use crate::OutboundEvent;
use gwt::usage_collection::{monitor_rows, Poller, TICK_SECS};
use gwt::BackendEvent;

/// Called when the account rows meaningfully change, alongside the client broadcast.
///
/// Issue #3616: the quota classifier lives in `AppRuntime`, which only the tao
/// event loop can touch, so the caller supplies the hop. Taking a callback
/// rather than an `EventLoopProxy` keeps this module free of the event enum.
pub type AccountsObserver = Arc<dyn Fn(Vec<ProviderUsage>) + Send + Sync>;

/// Spawn the usage poller onto the shared tokio runtime.
pub fn spawn_usage_poller(
    runtime: &tokio::runtime::Runtime,
    clients: ClientHub,
    refresh: Arc<Notify>,
    project_roots: Arc<RwLock<Vec<PathBuf>>>,
    observe_accounts: AccountsObserver,
) {
    drop(
        runtime
            .handle()
            .spawn(run(clients, refresh, project_roots, observe_accounts)),
    );
}

/// Who reads the usage. Exactly one of them does, so that the pause between two
/// reads of an account holds (provider-usage-and-rate-limits FR-006, FR-007).
enum Source {
    ThisProcess(Box<Poller>),
    TerminalGwtd(gwt::terminal_gwtd::Client),
}

impl Source {
    fn new(terminal_gwtd: bool) -> Self {
        if terminal_gwtd {
            match gwt::terminal_gwtd::Client::of_this_gwt() {
                Ok(client) => return Self::TerminalGwtd(client),
                Err(error) => tracing::warn!(%error, "terminal gwtd is not available"),
            }
        }
        Self::ThisProcess(Box::default())
    }

    async fn collect(
        &mut self,
        forced: bool,
        roots: Vec<PathBuf>,
    ) -> Result<UsageSnapshot, String> {
        match self {
            Self::TerminalGwtd(client) => client.usage(forced, roots).await,
            Self::ThisProcess(poller) => {
                let (returned, snapshot) = std::mem::take(poller.as_mut())
                    .poll_in_background(UtcTimestamp::now(), forced, roots)
                    .await
                    .map_err(|error| error.to_string())?;
                **poller = returned;
                Ok(snapshot)
            }
        }
    }
}

async fn run(
    clients: ClientHub,
    refresh: Arc<Notify>,
    project_roots: Arc<RwLock<Vec<PathBuf>>>,
    observe_accounts: AccountsObserver,
) {
    let terminal =
        gwt_config::Settings::load().is_ok_and(|settings| settings.project_owner.terminal_gwtd);
    let mut source = Source::new(terminal);
    let mut observed_accounts = None;
    let mut ticker = interval(Duration::from_secs(TICK_SECS));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // A refresh request immediately rereads local authentication and usage. Claude
        // automatic HTTP requests retain the 180s cadence floor.
        let forced = tokio::select! {
            _ = ticker.tick() => false,
            _ = refresh.notified() => true,
        };
        // FR-007: do nothing (no network, no credential access) when the GUI
        // is closed.
        // An agent pane socket can outlive the last browser (#8115).
        if !clients.browser_session_state().1 {
            continue;
        }
        #[cfg(not(test))]
        crate::session_ledger_cache::schedule_retention(&gwt_core::paths::gwt_sessions_dir());
        let roots = project_roots
            .read()
            .map(|roots| roots.clone())
            .unwrap_or_default();
        let snapshot = match source.collect(forced, roots.clone()).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(%error, "usage collection worker failed; retrying next tick");
                continue;
            }
        };
        // Issue #5597: only meaningful changes need a GUI-thread update.
        // The existing terminal-convergence clock still sweeps pending quota
        // candidates even when the account observation remains unchanged.
        let monitored = monitor_rows(&snapshot.accounts);
        if account_usage_changed(&mut observed_accounts, &monitored) {
            observe_accounts(monitored);
        }
        clients.dispatch(usage_events(&snapshot, clients.browser_scopes(), &roots));
    }
}

/// Address one snapshot to the windows that are open. Every window shows the
/// accounts and the running sessions. Past sessions count only toward their own
/// project's totals, and a long-used machine has thousands of them, so only
/// that project's windows receive them, added up (#8121).
fn usage_events(
    snapshot: &UsageSnapshot,
    scopes: Vec<ClientScope>,
    project_roots: &[PathBuf],
) -> Vec<OutboundEvent> {
    let roots = project_roots
        .iter()
        .filter_map(|root| {
            let key = gwt_core::project_execution_policy::project_key(root);
            Some((key, dunce::canonicalize(root).ok()?))
        })
        .collect::<Vec<_>>();
    scopes
        .into_iter()
        .map(|scope| {
            let project = match &scope {
                ClientScope::Hub => None,
                ClientScope::Project(key) => Some(key.as_str()),
            };
            let own = roots
                .iter()
                .filter(|(key, _)| project == Some(key.as_str()))
                .map(|(_, root)| root.as_path())
                .collect::<Vec<_>>();
            let event = BackendEvent::ProviderUsage {
                accounts: snapshot.accounts.clone(),
                sessions: {
                    let mut rows = past_session_totals(&snapshot.sessions, &own);
                    rows.extend(
                        snapshot
                            .sessions
                            .iter()
                            .filter(|session| session.active)
                            .cloned(),
                    );
                    rows
                },
                consumption: snapshot.consumption.clone(),
                providers: snapshot.providers.clone(),
            };
            match scope {
                ClientScope::Hub => OutboundEvent::hub(event),
                ClientScope::Project(key) => OutboundEvent::project(key, event),
            }
        })
        .collect()
}

/// The past sessions of these projects, added up for each member and provider.
/// The windows only show sums of them. A value that one session does not know
/// is unknown for the sum too, and so is a measurement that failed.
fn past_session_totals(sessions: &[SessionUsage], projects: &[&Path]) -> Vec<SessionUsage> {
    if projects.is_empty() {
        return Vec::new();
    }
    // A conversation counts once, and a running session comes before a past one.
    let conversation = |session: &SessionUsage| {
        let id = session.provider_session_id.as_ref();
        (session.provider, id.unwrap_or(&session.session_id).clone())
    };
    let mut seen = sessions
        .iter()
        .filter(|session| session.active)
        .map(conversation)
        .collect::<HashSet<_>>();
    let mut totals = BTreeMap::<_, SessionUsage>::new();
    for session in sessions.iter().filter(|session| !session.active) {
        let Some(project) = session.project_path.as_deref().filter(|path| {
            projects
                .iter()
                .any(|project| project.as_os_str() == path.as_os_str())
        }) else {
            continue;
        };
        if !seen.insert(conversation(session)) {
            continue;
        }
        let member = session.agent_member_id.as_deref();
        let key = (project, session.provider.as_str(), member);
        match totals.get_mut(&key) {
            Some(total) => add_session(total, session),
            None => {
                let total = SessionUsage {
                    session_id: format!("past-{}", member.unwrap_or("unassigned")),
                    provider_session_id: None,
                    model: None,
                    substituted_for: None,
                    reported_context_left_pct: None,
                    context_used_tokens: None,
                    context_limit_tokens: None,
                    context_left_pct: None,
                    ..session.clone()
                };
                totals.insert(key, total);
            }
        }
    }
    totals.into_values().collect()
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

/// Poll timestamps and the age of an already-stale reading do not alter quota
/// decisions. Preserve state transitions, account identity and every usage
/// window (including its reset) when deciding whether the GUI needs a notice.
fn account_usage_changed(
    previous: &mut Option<Vec<ProviderUsage>>,
    accounts: &[ProviderUsage],
) -> bool {
    let current = accounts
        .iter()
        .cloned()
        .map(|mut account| {
            account.fetched_at = None;
            if let UsageState::Stale { age_secs } = &mut account.state {
                *age_secs = 0;
            }
            account
        })
        .collect::<Vec<_>>();
    if previous.as_ref() == Some(&current) {
        return false;
    }
    *previous = Some(current);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::usage::{codex, UsageProvider, WindowKind};
    use time::Duration as SignedDuration;

    fn now() -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_780_000_000, 0).unwrap()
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
    fn issue8115_disconnected_autonomous_project_skips_usage_ticks_and_refreshes() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let mut monitor = gwt::IssueMonitorState::with_prefs(
            Default::default(),
            gwt::IssueMonitorPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[42], "owner", "2026-11-29T05:14:00Z");
        gwt::save_issue_monitor_prefs(
            &gwt::issue_monitor_prefs_path_for_repo_path(&root),
            &monitor.prefs(),
        )
        .unwrap();
        let clients = ClientHub::default();
        let _queue = clients.register("gui".into());
        clients.unregister("gui");
        let _pane = clients.register_pane_for_test("agent".into());
        assert!(clients.has_clients());
        assert!(!clients.browser_session_state().1);

        // The current-thread runtime starts no worker of its own. Even a poll
        // that would publish nothing must not start the blocking collector.
        let workers = Arc::new(AtomicUsize::new(0));
        let started = workers.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .on_thread_start(move || {
                started.fetch_add(1, Ordering::SeqCst);
            })
            .build()
            .unwrap();
        runtime.block_on(async {
            let refresh = Arc::new(Notify::new());
            let poller = run(
                clients,
                refresh.clone(),
                Arc::new(RwLock::new(vec![root])),
                Arc::new(|_| panic!("usage published without a GUI")),
            );
            tokio::pin!(poller);
            // Exercise the initial tick, another interval and a forced refresh.
            tokio::select! {
                biased;
                _ = &mut poller => panic!("poller terminated"),
                _ = async {
                    tokio::time::sleep(Duration::from_secs(TICK_SECS + 1)).await;
                    refresh.notify_one();
                    tokio::task::yield_now().await;
                } => {}
            }
        });
        drop(runtime);
        assert_eq!(workers.load(Ordering::SeqCst), 0);
    }

    /// Issue #8121: thousands of past sessions reach only their own project.
    #[test]
    fn past_sessions_are_sent_only_to_their_own_project() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let roots = ["one", "two"].map(|name| {
            let root = temp.path().join(name);
            std::fs::create_dir(&root).unwrap();
            root
        });
        let row = |id: &str, root: &PathBuf, active: bool| {
            let mut usage = codex::parse_codex_session(id, "");
            usage.session_id = id.into();
            usage.project_path = Some(dunce::canonicalize(root).unwrap());
            usage.active = active;
            usage
        };
        let snapshot = UsageSnapshot {
            sessions: vec![
                row("one-past", &roots[0], false),
                row("one-live", &roots[0], true),
                row("two-past", &roots[1], false),
                row("two-live", &roots[1], true),
            ],
            ..Default::default()
        };
        let clients = ClientHub::default();
        let hub = clients.register("hub".into());
        let projects = roots.clone().map(|root| {
            let key = gwt_core::project_execution_policy::project_key(&root);
            let scope = ClientScope::Project(gwt_core::repo_hash::ProjectKey::parse(&key).unwrap());
            clients.register_scoped(key, scope)
        });
        let pane = clients.register_pane_for_test("agent".into());

        clients.dispatch(usage_events(&snapshot, clients.browser_scopes(), &roots));

        let received = |queue: &crate::embedded_server::ClientQueue| {
            let event: serde_json::Value =
                serde_json::from_str(&queue.try_recv().unwrap()).unwrap();
            assert!(queue.try_recv().is_none(), "one snapshot for each window");
            event["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["session_id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(received(&hub), ["one-live", "two-live"]);
        for project in &projects {
            assert_eq!(
                received(project),
                ["past-unassigned", "one-live", "two-live"]
            );
        }
        assert!(pane.try_recv().is_none());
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
        let own = [project.as_path()];

        let totals = past_session_totals(&rows, &own);
        assert_eq!(totals.len(), 2);
        let (other, ada) = (&totals[0], &totals[1]);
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
        let ada = past_session_totals(&rows, &own).remove(1);
        assert_eq!(ada.state, UsageState::NoData);
        assert_eq!(ada.telemetry.as_ref().unwrap().today_input_tokens, None);
        rows[1].state = UsageState::Disabled;
        rows[1].telemetry = None;
        rows[2].telemetry = Some(telemetry(Some(3)));
        let ada = past_session_totals(&rows, &own).remove(1);
        assert_eq!(ada.state, UsageState::Disabled);
        assert_eq!(ada.telemetry.as_ref().unwrap().today_input_tokens, None);

        assert!(past_session_totals(&rows, &[Path::new("/other")]).is_empty());
        assert!(past_session_totals(&rows, &[]).is_empty());
    }

    #[test]
    fn account_notifications_ignore_poll_time_but_preserve_usage_changes() {
        let mut previous = None;
        let mut account = account_with_weekly_reset(UsageProvider::Codex, Some(now()));
        assert!(account_usage_changed(
            &mut previous,
            std::slice::from_ref(&account)
        ));
        account.fetched_at = Some(now() + SignedDuration::seconds(30));
        assert!(!account_usage_changed(
            &mut previous,
            std::slice::from_ref(&account)
        ));
        account.windows[0].used_percent = 100.0;
        account.limit_reached = true;
        assert!(account_usage_changed(
            &mut previous,
            std::slice::from_ref(&account)
        ));
        account.state = UsageState::Stale { age_secs: 300 };
        assert!(account_usage_changed(
            &mut previous,
            std::slice::from_ref(&account)
        ));
        account.state = UsageState::Stale { age_secs: 330 };
        assert!(!account_usage_changed(
            &mut previous,
            std::slice::from_ref(&account)
        ));
        account.account_id = Some("replacement".into());
        assert!(account_usage_changed(
            &mut previous,
            std::slice::from_ref(&account)
        ));
        account.windows[0].resets_at = Some(now() + SignedDuration::days(7));
        assert!(account_usage_changed(&mut previous, &[account]));
    }
}
