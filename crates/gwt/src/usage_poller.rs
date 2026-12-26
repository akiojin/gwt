//! Background provider-usage updates for the open windows (SPEC-2970).
//!
//! Runs as a tokio task for the lifetime of the GUI process but only does work
//! while at least one browser client is connected (FR-007). Each tick it asks
//! for a [`UsageSnapshot`] and sends it to the open windows as
//! [`BackendEvent::ProviderUsage`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{ProviderUsage, UsageSnapshot, UsageState};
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

/// Wakes the poller before its next tick.
#[derive(Default)]
pub struct UsageRefresh {
    wake: Notify,
    /// A person asked, or changed what is read.
    reread: AtomicBool,
}

impl UsageRefresh {
    /// Read everything again, without the pause between two reads of an
    /// account.
    pub fn reread(&self) {
        self.reread.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    /// A window opened and shows nothing yet. What is known is enough, so the
    /// pause holds however often windows open or connect again.
    pub fn show(&self) {
        self.wake.notify_one();
    }

    /// Whether everything is to be read again.
    async fn asked(&self) -> bool {
        self.wake.notified().await;
        self.reread.swap(false, Ordering::AcqRel)
    }
}

/// Spawn the usage poller onto the shared tokio runtime.
pub fn spawn_usage_poller(
    runtime: &tokio::runtime::Runtime,
    clients: ClientHub,
    refresh: Arc<UsageRefresh>,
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
    refresh: Arc<UsageRefresh>,
    project_roots: Arc<RwLock<Vec<PathBuf>>>,
    observe_accounts: AccountsObserver,
) {
    let owner = gwt_config::Settings::load()
        .unwrap_or_default()
        .project_owner;
    if owner.project_lanes {
        tokio::spawn(crate::project_lane_watch::run(
            clients.clone(),
            project_roots.clone(),
        ));
    }
    let mut source = Source::new(owner.terminal_gwtd);
    let mut observed_accounts = None;
    let mut ticker = interval(Duration::from_secs(TICK_SECS));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // What a person asks for is read at once. Every other read keeps the
        // 180s between two Claude requests.
        let forced = tokio::select! {
            _ = ticker.tick() => false,
            reread = refresh.asked() => reread,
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
        if let Some(message) = gwt::daily_tokens::due(&snapshot.consumption) {
            clients.dispatch(vec![OutboundEvent::global_update_notice("info", message)]);
        }
    }
}

/// Address one snapshot to the windows that are open. Every window shows the
/// accounts and the running sessions. The totals of past sessions reach only
/// their own project's windows (#8121).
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
                sessions: snapshot
                    .sessions
                    .iter()
                    .filter(|session| {
                        session.active
                            || session
                                .project_path
                                .as_deref()
                                .is_some_and(|path| own.contains(&path))
                    })
                    .cloned()
                    .collect(),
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
        use std::sync::atomic::AtomicUsize;

        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let mut monitor = gwt::SchedulerState::with_prefs(
            Default::default(),
            gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[42], "owner", "2026-11-29T05:14:00Z");
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(&root),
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
            let refresh = Arc::new(UsageRefresh::default());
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
                    refresh.reread();
                    tokio::task::yield_now().await;
                } => {}
            }
        });
        drop(runtime);
        assert_eq!(workers.load(Ordering::SeqCst), 0);
    }

    /// FR-006: only a person skips the pause between two Claude requests.
    #[tokio::test]
    async fn a_window_that_opens_does_not_ask_for_a_new_read() {
        let refresh = UsageRefresh::default();
        refresh.show();
        assert!(!refresh.asked().await);
        refresh.reread();
        refresh.show();
        assert!(refresh.asked().await);
        refresh.show();
        assert!(!refresh.asked().await);
    }

    /// Issue #9051: the lanes cost nothing until they are chosen, and nothing
    /// starts for them while no window is open.
    #[test]
    fn project_lanes_are_watched_only_when_they_are_chosen() {
        for (chosen, watching) in [(false, 0), (true, 1)] {
            let temp = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
            let mut settings = gwt_config::Settings::default();
            settings.project_owner.project_lanes = chosen;
            settings.save_global().unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap();
            runtime.block_on(async {
                let poller = run(
                    ClientHub::default(),
                    Arc::new(UsageRefresh::default()),
                    Arc::new(RwLock::new(vec![temp.path().join("project")])),
                    Arc::new(|_| {}),
                );
                tokio::select! {
                    biased;
                    () = poller => panic!("poller terminated"),
                    () = tokio::time::sleep(Duration::from_secs(TICK_SECS * 4)) => {}
                }
            });
            assert_eq!(runtime.metrics().num_alive_tasks(), watching);
            let terminal = temp.path().join(".gwt/machine-state/terminal-gwtd");
            assert!(!terminal.exists(), "no process was asked for");
        }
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
        assert_eq!(received(&projects[0]), ["one-past", "one-live", "two-live"]);
        assert_eq!(received(&projects[1]), ["one-live", "two-past", "two-live"]);
        assert!(pane.try_recv().is_none());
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
