//! Reports a blocked frontend dispatch even if its handler never returns.

use std::{
    collections::BTreeMap,
    sync::{mpsc, Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use gwt_core::error_ledger::{ErrorKind, ErrorRecord};
use gwt_core::timestamp::UtcTimestamp;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

const STALL_THRESHOLD: Duration = Duration::from_millis(100);
const PERSIST_THRESHOLD: Duration = Duration::from_secs(5);
const LEDGER_LOCK_TIMEOUT: Duration = Duration::from_secs(2);

struct ActiveDispatch {
    event: String,
    started: Instant,
    started_at: UtcTimestamp,
    reported: bool,
    persisted: bool,
}

impl ActiveDispatch {
    fn new(event: String, started: Instant) -> Self {
        Self {
            event,
            started,
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
            reported: false,
            persisted: false,
        }
    }

    fn report_due(&mut self, now: Instant) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.started);
        if !self.persisted && elapsed >= PERSIST_THRESHOLD {
            // A late first observation consumes both reports, avoiding duplicate rows.
            self.reported = true;
            self.persisted = true;
            return Some(elapsed);
        }
        if self.reported || elapsed <= STALL_THRESHOLD {
            return None;
        }
        self.reported = true;
        Some(elapsed)
    }
}

/// A rare, on-demand process sample, never a second periodic resource poller.
/// The CPU value measures this interval after detection (1 core = 100%).
fn persist_stall(event: &str, elapsed: Duration, started_at: UtcTimestamp) -> std::io::Result<()> {
    let detected_at = gwt_core::timestamp::UtcTimestamp::now();
    let pid = sysinfo::Pid::from_u32(std::process::id());
    let mut system = System::new().map_err(std::io::Error::other)?;
    let refresh = ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .without_tasks();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh);
    // Windows creates a cold counter on the first refresh and cannot update it
    // until the minimum interval elapses. Establish its baseline before timing
    // the sample; otherwise CPU is averaged from zero (since system boot).
    thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh);
    let sample_started = Instant::now();
    thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh);
    let mut context = BTreeMap::from([
        ("event".into(), event.to_owned()),
        ("started_at".into(), started_at.to_rfc3339()),
        ("detected_at".into(), detected_at.to_rfc3339()),
        ("elapsed_ms".into(), elapsed.as_millis().to_string()),
        ("pid".into(), pid.as_u32().to_string()),
        ("version".into(), env!("CARGO_PKG_VERSION").to_owned()),
        (
            "resources_sampled_at".into(),
            gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        ),
        (
            "cpu_sample_ms".into(),
            sample_started.elapsed().as_millis().to_string(),
        ),
    ]);
    if let Some(process) = system.process(pid) {
        context.insert("rss_bytes".into(), process.memory().to_string());
        context.insert("cpu_percent".into(), process.cpu_usage().to_string());
    } else {
        context.insert(
            "resources_unavailable".into(),
            "GUI process was not found".into(),
        );
    }
    let record = ErrorRecord::new_host(
        ErrorKind::GuiEventLoopStall,
        format!(
            "{event} is blocking the GUI event loop ({}ms)",
            elapsed.as_millis()
        ),
    )
    .with_context(context);
    // Shutdown joins this observer, so another ledger writer cannot hold it
    // indefinitely. Uncontended appends still use the existing ledger contract.
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + LEDGER_LOCK_TIMEOUT,
    );
    gwt_core::error_ledger::record(record).map(|_| ())
}

#[derive(Default)]
struct State {
    active: Option<ActiveDispatch>,
    /// When the worker looks again by itself. `None` while it waits to be woken.
    next_look: Option<Instant>,
    /// Times the worker woke up. Waking it for each event costs more than most events.
    #[cfg(test)]
    looks: usize,
    shutdown: bool,
}

pub(crate) struct DispatchWatchdog {
    shared: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl DispatchWatchdog {
    pub(crate) fn start() -> Self {
        #[cfg(test)]
        let home = gwt_core::test_support::gwt_home_override();
        Self::with_reporters(
            |event, elapsed, error| {
                if let Some(error) = error {
                    tracing::warn!(%error, "cannot persist GUI dispatch stall");
                }
                tracing::warn!(
                    target: "gwt.frontend.timing",
                    event,
                    elapsed_ms = elapsed.as_secs_f64() * 1000.0,
                    "frontend dispatch still running"
                );
            },
            move |event, elapsed, started_at| {
                #[cfg(test)]
                let _home = home
                    .as_ref()
                    .map(gwt_core::test_support::ScopedGwtHome::set);
                persist_stall(event, elapsed, started_at)
            },
        )
    }

    fn with_reporters(
        warning: impl Fn(&str, Duration, Option<&std::io::Error>) + Send + 'static,
        persist: impl Fn(&str, Duration, UtcTimestamp) -> std::io::Result<()> + Send + 'static,
    ) -> Self {
        let (warning_tx, warning_rx) =
            mpsc::sync_channel::<(String, Duration, Option<std::io::Error>)>(1);
        // A subscriber may never return. Detach this single bounded warning
        // worker so neither observation nor GUI shutdown waits for logging.
        drop(
            thread::Builder::new()
                .name("frontend-dispatch-warnings".into())
                .spawn(move || {
                    while let Ok((event, elapsed, error)) = warning_rx.recv() {
                        warning(&event, elapsed, error.as_ref());
                    }
                })
                .expect("spawn frontend dispatch warning worker"),
        );
        Self::with_reporter(move |event, elapsed, started_at| {
            let error = if elapsed >= PERSIST_THRESHOLD {
                persist(event, elapsed, started_at).err()
            } else {
                None
            };
            // Warnings are best effort if the subscriber or its queue is stuck.
            let _ = warning_tx.try_send((event.to_owned(), elapsed, error));
        })
    }

    fn with_reporter(report: impl Fn(&str, Duration, UtcTimestamp) + Send + 'static) -> Self {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let worker_state = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("frontend-dispatch-watchdog".into())
            .spawn(move || {
                let (lock, wake) = &*worker_state;
                let mut state = lock.lock().unwrap();
                while !state.shutdown {
                    #[cfg(test)]
                    {
                        state.looks += 1;
                    }
                    if let Some(active) = state.active.as_mut().filter(|active| !active.persisted) {
                        let now = Instant::now();
                        if let Some(elapsed) = active.report_due(now) {
                            let event = active.event.clone();
                            let started_at = active.started_at;
                            // Diagnostics describe the active handler at detection. OS,
                            // logger and ledger work must never delay its GUI guard.
                            drop(state);
                            report(&event, elapsed, started_at);
                            state = lock.lock().unwrap();
                            continue;
                        }
                        let threshold = if active.reported {
                            PERSIST_THRESHOLD
                        } else {
                            STALL_THRESHOLD
                        };
                        let remaining =
                            threshold.saturating_sub(now.saturating_duration_since(active.started));
                        state.next_look = Some(now + remaining);
                        state = wake.wait_timeout(state, remaining).unwrap().0;
                    } else {
                        state.next_look = None;
                        state = wake.wait(state).unwrap();
                    }
                }
            })
            .expect("spawn frontend dispatch watchdog");
        Self {
            shared,
            worker: Some(worker),
        }
    }

    // The mutable borrow prevents overlapping dispatch guards on this event loop.
    pub(crate) fn enter(&mut self, event: impl Into<String>) -> DispatchGuard<'_> {
        let (lock, wake) = &*self.shared;
        let started = Instant::now();
        let mut state = lock.lock().unwrap();
        state.active = Some(ActiveDispatch::new(event.into(), started));
        // A worker that already looks before this dispatch can stall finds it by itself.
        let must_wake = state
            .next_look
            .is_none_or(|next_look| next_look > started + STALL_THRESHOLD);
        if must_wake {
            // The next dispatch may start before the worker runs; one wake-up serves both.
            state.next_look = Some(started);
        }
        drop(state);
        if must_wake {
            wake.notify_one();
        }
        DispatchGuard { watchdog: self }
    }
}

impl Drop for DispatchWatchdog {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap().shutdown = true;
        wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) struct DispatchGuard<'a> {
    watchdog: &'a DispatchWatchdog,
}

impl DispatchGuard<'_> {
    /// A queued completion can unwrap to a more specific handler on this dispatch.
    pub(crate) fn set_event(&mut self, event: &str) {
        if let Some(active) = self.watchdog.shared.0.lock().unwrap().active.as_mut() {
            active.event = event.to_owned();
        }
    }
}

impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        // The worker sees the cleared dispatch when it next looks; there is nothing to report.
        self.watchdog.shared.0.lock().unwrap().active = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_reports_once_and_only_after_one_hundred_ms() {
        let started = Instant::now();
        let mut active = ActiveDispatch::new("refresh".into(), started);
        assert_eq!(active.report_due(started), None);
        assert_eq!(active.report_due(started + STALL_THRESHOLD), None);
        assert_eq!(
            active.report_due(started + Duration::from_millis(101)),
            Some(Duration::from_millis(101))
        );
        assert_eq!(active.report_due(started + Duration::from_secs(1)), None);
    }

    #[test]
    fn long_stall_is_reported_after_the_initial_timing_warning() {
        let started = Instant::now();
        let mut active = ActiveDispatch::new("TerminalConvergenceTick".into(), started);
        assert!(active
            .report_due(started + Duration::from_millis(101))
            .is_some());
        assert_eq!(
            active.report_due(started + Duration::from_secs(5)),
            Some(Duration::from_secs(5))
        );
        assert_eq!(active.report_due(started + Duration::from_secs(6)), None);
    }

    #[test]
    fn blocked_warning_does_not_block_persistence_or_dispatch_shutdown() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (persisted_tx, persisted_rx) = mpsc::channel();
        let (completed_tx, completed_rx) = mpsc::channel();
        let mut watchdog = DispatchWatchdog::with_reporters(
            move |_, elapsed, _| {
                if elapsed < PERSIST_THRESHOLD {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                }
            },
            move |event, elapsed, _| {
                persisted_tx.send((event.to_owned(), elapsed)).unwrap();
                Ok(())
            },
        );
        let guard = watchdog.enter("refresh");
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Observe the long-stall threshold while the initial warning is blocked.
        guard
            .watchdog
            .shared
            .0
            .lock()
            .unwrap()
            .active
            .as_mut()
            .unwrap()
            .started -= Duration::from_secs(6);
        guard.watchdog.shared.1.notify_one();
        let persisted = persisted_rx.recv_timeout(Duration::from_secs(5));
        drop(guard);
        let progressed = thread::scope(|scope| {
            scope.spawn(move || {
                drop(watchdog);
                completed_tx.send(()).unwrap();
            });
            let progressed = completed_rx.recv_timeout(Duration::from_secs(5)).is_ok();
            // Always release the warning before asserting, including the RED case.
            release_tx.send(()).unwrap();
            progressed
        });
        assert!(
            persisted.is_ok(),
            "blocked warning prevented durable reporting"
        );
        assert_eq!(persisted.unwrap().0, "refresh");
        assert!(progressed, "GUI shutdown waited for the warning worker");
    }

    #[test]
    fn stall_append_returns_when_another_writer_keeps_the_ledger_locked() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let ledger_dir = gwt_core::paths::gwt_error_ledger_dir();
        std::fs::create_dir_all(&ledger_dir).unwrap();
        let holder = std::fs::File::create(ledger_dir.join("errors.lock")).unwrap();
        fs2::FileExt::lock_exclusive(&holder).unwrap();
        let home_path = home.path().to_owned();
        let (tx, rx) = mpsc::channel();
        let result = thread::scope(|scope| {
            scope.spawn(move || {
                let _home = gwt_core::test_support::ScopedGwtHome::set(&home_path);
                tx.send(persist_stall(
                    "refresh",
                    Duration::from_secs(6),
                    gwt_core::timestamp::UtcTimestamp::now(),
                ))
                .unwrap();
            });
            let result = rx.recv_timeout(Duration::from_secs(10));
            // Release our holder before joining, including the unbounded RED case.
            fs2::FileExt::unlock(&holder).unwrap();
            result
        });
        let error = result
            .expect("diagnostic append waited indefinitely for another ledger writer")
            .expect_err("contended diagnostic append should report its expired deadline");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn long_live_dispatch_is_persisted_with_process_resources_but_fast_dispatch_is_not() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut watchdog = DispatchWatchdog::start();
        drop(watchdog.enter("fast"));
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());

        let guard = watchdog.enter("TerminalConvergenceTick");
        {
            let mut state = guard.watchdog.shared.0.lock().unwrap();
            let active = state.active.as_mut().unwrap();
            // Advance the observed duration rather than wait for the threshold.
            active.started -= Duration::from_secs(6);
            active.started_at -= time::Duration::seconds(6);
        }
        guard.watchdog.shared.1.notify_one();
        let deadline = Instant::now() + Duration::from_secs(10);
        let records = loop {
            let records = gwt_core::error_ledger::list_since(None).unwrap();
            if !records.is_empty() || Instant::now() >= deadline {
                break records;
            }
            // Keep a core busy throughout sampling so a cold Windows CPU
            // counter (averaged since boot) cannot masquerade as this interval.
            let busy_until = Instant::now() + Duration::from_millis(100);
            while Instant::now() < busy_until {
                std::hint::spin_loop();
            }
        };
        // The ledger row must exist before the GUI handler returns.
        assert_eq!(records.len(), 1, "missing live dispatch stall record");
        let row = &records[0];
        assert_eq!(row.kind, ErrorKind::GuiEventLoopStall);
        assert_eq!(row.scope, gwt_core::error_ledger::ErrorScope::Host);
        assert_eq!(row.context["event"], "TerminalConvergenceTick");
        assert_eq!(row.context["pid"], std::process::id().to_string());
        assert_eq!(row.context["version"], env!("CARGO_PKG_VERSION"));
        assert!(row.context["elapsed_ms"].parse::<u64>().unwrap() >= 6000);
        assert!(row.context["rss_bytes"].parse::<u64>().unwrap() > 0);
        let cpu_percent = row.context["cpu_percent"].parse::<f32>().unwrap();
        assert!(cpu_percent.is_finite());
        #[cfg(windows)]
        assert!(cpu_percent > 1.0, "busy interval reported {cpu_percent}%");
        assert!(row.context["cpu_sample_ms"].parse::<u64>().unwrap() > 0);
        for key in ["started_at", "detected_at", "resources_sampled_at"] {
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&row.context[key]).unwrap();
        }
        drop(guard);
        drop(watchdog);
        assert_eq!(gwt_core::error_ledger::list_since(None).unwrap().len(), 1);
    }

    #[test]
    fn reports_a_handler_while_its_guard_is_still_alive() {
        let (tx, rx) = mpsc::channel();
        let mut watchdog = DispatchWatchdog::with_reporter(move |event, elapsed, _| {
            tx.send((event.to_owned(), elapsed)).unwrap();
        });
        let mut guard = watchdog.enter("refresh");
        let (event, elapsed) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(event, "refresh");
        assert!(elapsed > STALL_THRESHOLD);
        guard.set_event("completion");
        assert_eq!(
            guard
                .watchdog
                .shared
                .0
                .lock()
                .unwrap()
                .active
                .as_ref()
                .unwrap()
                .event,
            "completion"
        );
        drop(guard);
        assert!(watchdog.shared.0.lock().unwrap().active.is_none());
        drop(watchdog);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_burst_of_short_dispatches_does_not_wake_the_watchdog_each_time() {
        let mut watchdog = DispatchWatchdog::with_reporter(|_, _, _| {});
        let started = Instant::now();
        for _ in 0..2_000 {
            drop(watchdog.enter("output"));
        }
        let looks = watchdog.shared.0.lock().unwrap().looks;
        // One look when it starts, one for the first dispatch, then one per threshold.
        let expected = started.elapsed().as_millis() / STALL_THRESHOLD.as_millis() * 2 + 6;
        assert!(
            (looks as u128) <= expected,
            "the watchdog looked {looks} times, expected at most {expected}"
        );
    }

    #[test]
    fn a_stall_right_after_a_reported_one_is_still_reported_in_time() {
        let (tx, rx) = mpsc::channel();
        let mut watchdog = DispatchWatchdog::with_reporter(move |event, elapsed, _| {
            tx.send((event.to_owned(), elapsed)).unwrap();
        });
        let first = watchdog.enter("first");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, "first");
        // The worker now sleeps until the five-second threshold of the first dispatch.
        while watchdog_sleeps_until(first.watchdog) < Some(Instant::now() + Duration::from_secs(1))
        {
            thread::yield_now();
        }
        drop(first);
        let _second = watchdog.enter("second");
        let (event, elapsed) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(event, "second");
        assert!(elapsed < PERSIST_THRESHOLD);
    }

    fn watchdog_sleeps_until(watchdog: &DispatchWatchdog) -> Option<Instant> {
        watchdog.shared.0.lock().unwrap().next_look
    }
}
