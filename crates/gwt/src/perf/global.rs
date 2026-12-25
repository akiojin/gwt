//! The process-wide performance collector (Issue #4145 AC-1).
//!
//! Most of the instrumented call sites are free functions on background pools
//! (`prepare_project_open`, `spawn_agent_window_async_with_claim`,
//! `search_project_index_attempt`) or live in the `gwtd` binary, which never
//! sees the GUI's `AppRuntime`. Threading a sink handle through all of them
//! would be invasive churn, so collection follows the established process-wide
//! pattern used by `gwt_core::process_console` and `gwt_core::error_ledger`:
//! one installed singleton plus fail-open free functions.
//!
//! Every entry point here is fail-open. An uninstalled collector, a disabled
//! kill switch, a poisoned lock or a write error is a silent no-op — perf
//! collection must never be able to break the path it measures.

use std::{
    borrow::Cow,
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use gwt_config::PerfConfig;
use gwt_core::workspace_projection::io_profile::{ProjectionIoProfileScope, ProjectionIoTotals};

use super::{
    budget::PerfBudgets,
    developer::{self, Cpu, CpuClock},
    record::{PerfRecord, PerfStream, PerfUnit},
    route::PerfRoute,
    self_budget::SelfBudgetGovernor,
    PerfSink, OPERATION_ROLE_MUTATION, OPERATION_ROLE_READ, OPERATION_TARGET_PREFIX,
};

static GLOBAL: OnceLock<Mutex<PerfRuntime>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Kill switch, budgets, smoothing and self-budget wired to one sink.
pub struct PerfRuntime {
    sink: PerfSink,
    budgets: PerfBudgets,
    governor: SelfBudgetGovernor,
    last_collection_at: Option<Instant>,
}

impl PerfRuntime {
    /// Build a runtime from the persisted performance settings.
    pub fn from_config(config: &PerfConfig) -> io::Result<Self> {
        Self::with_sink(PerfSink::from_config(config)?, config)
    }

    /// Build a runtime that appends only to an already-established perf log.
    pub fn appending_to_established_log(config: &PerfConfig) -> io::Result<Self> {
        Self::with_sink(PerfSink::appending_to_established_log(config)?, config)
    }

    fn with_sink(sink: PerfSink, config: &PerfConfig) -> io::Result<Self> {
        Ok(Self {
            sink,
            budgets: PerfBudgets::resolve(&config.budgets),
            governor: SelfBudgetGovernor::new(config.self_budget_cpu_percent),
            last_collection_at: None,
        })
    }

    /// Follow changed settings. Records already written stay, except those the
    /// new retention period no longer covers.
    pub fn reconfigure(&mut self, config: &PerfConfig) -> io::Result<()> {
        *self = Self::from_config(config)?;
        Ok(())
    }

    /// Whether collection and persistence are enabled.
    pub fn is_enabled(&self) -> bool {
        self.sink.is_enabled()
    }

    /// The budgets in force for this process.
    pub fn budgets(&self) -> &PerfBudgets {
        &self.budgets
    }

    /// Current self-budget thinning factor.
    pub fn sampling_divisor(&self) -> u32 {
        self.governor.sampling_divisor()
    }

    /// Record one end-to-end route measurement.
    pub fn record_route(&mut self, route: PerfRoute, elapsed: Duration) {
        let budget = route.budget_ms(&self.budgets);
        self.record(
            PerfStream::Ui,
            route.target(),
            None,
            elapsed.as_secs_f64() * 1_000.0,
            Some(budget),
        );
    }

    /// Record one phase of a route (Issue #4283 AC-5): a sample that
    /// attributes the route total to its dominant step. It has a budget only
    /// when the phase is a whole path of its own (Issue #8104).
    pub fn record_route_phase(&mut self, route: PerfRoute, phase: &str, elapsed: Duration) {
        let target = route.phase_target(phase);
        let budget = super::path_budget::budget_for_target(&target);
        self.record(
            PerfStream::Ui,
            target,
            None,
            elapsed.as_secs_f64() * 1_000.0,
            budget,
        );
    }

    /// Record one non-time quantity of a route (Issue #4397 AC-4), such as a
    /// state size or an item count: an unbudgeted sample in its own unit.
    pub fn record_route_metric(
        &mut self,
        route: PerfRoute,
        metric: &str,
        value: f64,
        unit: PerfUnit,
    ) {
        if !self.sink.is_enabled() || !value.is_finite() {
            return;
        }
        if self.governor.should_sample() {
            let sample = PerfRecord::sample(
                gwt_core::timestamp::UtcTimestamp::now(),
                PerfStream::Ui,
                route.metric_target(metric),
                value,
                unit,
            );
            let _ = self.sink.append(&sample);
        }
    }

    /// Record one gwtd operation measurement.
    pub fn record_operation(&mut self, operation: &str, elapsed: Duration, read_only: bool) {
        let role = if read_only {
            OPERATION_ROLE_READ
        } else {
            OPERATION_ROLE_MUTATION
        };
        let budget = self.budgets.for_operation(read_only);
        self.record(
            PerfStream::Op,
            format!("{OPERATION_TARGET_PREFIX}{operation}"),
            Some(role),
            elapsed.as_secs_f64() * 1_000.0,
            Some(budget),
        );
    }

    /// Record one phase of a gwtd operation (Issue #8111 AC-1): a sample next
    /// to `gwtd:<operation>`, budgeted like a route phase.
    pub fn record_operation_phase(&mut self, operation: &str, phase: &str, elapsed: Duration) {
        let target = operation_phase_target(operation, phase);
        let budget = super::path_budget::budget_for_target(&target);
        self.record(
            PerfStream::Op,
            target,
            None,
            elapsed.as_secs_f64() * 1_000.0,
            budget,
        );
    }

    /// Record the Work projection I/O one scope observed (Issue #8111 AC-1):
    /// one phase sample per phase that ran, so the count per measured interval
    /// is bounded by the number of phases.
    pub fn record_projection_io(
        &mut self,
        target: &ProjectionIoTarget,
        totals: &ProjectionIoTotals,
    ) {
        for (phase, total) in totals.recorded() {
            match target {
                ProjectionIoTarget::Route(route) => {
                    self.record_route_phase(*route, phase.name(), total.elapsed)
                }
                ProjectionIoTarget::Operation(operation) => {
                    self.record_operation_phase(operation, phase.name(), total.elapsed)
                }
                ProjectionIoTarget::HostOperation(operation) => self.record_operation_phase(
                    operation,
                    &format!("host_{}", phase.name()),
                    total.elapsed,
                ),
            }
        }
    }

    fn record(
        &mut self,
        stream: PerfStream,
        target: String,
        role: Option<&'static str>,
        value_ms: f64,
        budget: Option<f64>,
    ) {
        if !self.sink.is_enabled() || !value_ms.is_finite() {
            return;
        }

        let collection_started = Instant::now();
        let wall = self
            .last_collection_at
            .replace(collection_started)
            .map(|previous| collection_started.saturating_duration_since(previous))
            .unwrap_or_default();

        if self.governor.should_sample() {
            let now = gwt_core::timestamp::UtcTimestamp::now();
            let sample = with_role(
                PerfRecord::sample(now, stream, &target, value_ms, PerfUnit::Milliseconds),
                role,
            );
            let _ = match budget {
                Some(budget) => self.sink.append_budgeted(&sample, budget),
                None => self.sink.append(&sample),
            };
        }

        self.governor
            .observe_cost(collection_started.elapsed(), wall);
    }
}

/// The perf-log `target` for one named phase of a gwtd operation.
pub(crate) fn operation_phase_target(operation: &str, phase: &str) -> String {
    format!("phase:{OPERATION_TARGET_PREFIX}{operation}.{phase}")
}

/// What a [`ProjectionIoPhases`] interval is a part of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionIoTarget {
    Route(PerfRoute),
    /// The part of a gwtd operation that runs in the `gwtd` process.
    Operation(String),
    /// The part of a gwtd operation the Host executes on its behalf. Both
    /// processes append to one perf log, so the Host phases carry a `host_`
    /// prefix instead of blending into the caller's.
    HostOperation(String),
}

fn with_role(record: PerfRecord, role: Option<&'static str>) -> PerfRecord {
    match role {
        Some(role) => record.with_role(role),
        None => record,
    }
}

/// Install the process-wide collector.
///
/// Returns `false` when a collector is already installed or the sink could not
/// be created. Called once per binary; every later call is a no-op so a test
/// harness cannot accidentally replace a live collector.
pub fn install(config: &PerfConfig) -> bool {
    let Ok(runtime) = PerfRuntime::from_config(config) else {
        return false;
    };
    let enabled = runtime.is_enabled();
    let installed = GLOBAL.set(Mutex::new(runtime)).is_ok();
    if installed {
        ENABLED.store(enabled, Ordering::Relaxed);
    }
    installed
}

/// Follow a saved change of the performance settings without a restart.
///
/// Does nothing in a process that installed no collector. The previous sink
/// stays in force when the new one cannot be opened.
pub fn reconfigure(config: &PerfConfig) -> bool {
    let Some(installed) = GLOBAL.get() else {
        return false;
    };
    let Ok(mut runtime) = installed.lock() else {
        return false;
    };
    let applied = runtime.reconfigure(config).is_ok();
    ENABLED.store(runtime.is_enabled(), Ordering::Relaxed);
    applied
}

/// Install the collector from `~/.gwt/config.toml`, falling back to defaults.
pub fn install_from_settings() -> bool {
    let settings = gwt_config::Settings::load().unwrap_or_default();
    developer::install(&settings.developer_mode);
    developer::begin_reserved_capture(&settings.developer_mode);
    install(&settings.perf)
}

/// Install a collector that appends only to an already-established perf log.
///
/// The entry point for short-lived processes: `gwtd` measures its own
/// operations when the GUI has already established collection on this HOME, and
/// writes nothing at all otherwise.
pub fn install_appending_to_established_log_from_settings() -> bool {
    let settings = gwt_config::Settings::load().unwrap_or_default();
    developer::install_short_lived(&settings.developer_mode);
    let Ok(runtime) = PerfRuntime::appending_to_established_log(&settings.perf) else {
        return false;
    };
    let enabled = runtime.is_enabled();
    let installed = GLOBAL.set(Mutex::new(runtime)).is_ok();
    if installed {
        ENABLED.store(enabled, Ordering::Relaxed);
    }
    installed
}

/// Whether a collector has been installed in this process.
pub fn is_installed() -> bool {
    GLOBAL.get().is_some()
}

/// The kill switch in force, read without a foreground I/O mutex.
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Run `action` against the installed collector, if there is one.
fn with_runtime(action: impl FnOnce(&mut PerfRuntime)) {
    let Some(runtime) = GLOBAL.get() else {
        return;
    };
    let Ok(mut runtime) = runtime.lock() else {
        return;
    };
    action(&mut runtime);
}

/// Record one end-to-end route measurement, or do nothing when uninstalled.
pub fn record_route(route: PerfRoute, elapsed: Duration) {
    record_route_with_cpu(route, elapsed, None);
}

// Every `record_*` below keeps the perf sample first: the detail may be the one
// that fills a capture, and a sample taken after it would lose its mark.
fn record_route_with_cpu(route: PerfRoute, elapsed: Duration, clock: Option<CpuClock>) {
    let cpu = CpuClock::since(clock);
    with_runtime(|runtime| runtime.record_route(route, elapsed));
    developer::record_route(route, None, elapsed, cpu);
}

/// Record one route phase, or do nothing when uninstalled.
pub fn record_route_phase(route: PerfRoute, phase: &'static str, elapsed: Duration) {
    record_phase(route, phase.into(), elapsed, None);
}

/// Record one part of a route phase as `<phase>.<part>`, or do nothing when
/// uninstalled. Both words come from the source, never from data.
pub fn record_route_phase_part(
    route: PerfRoute,
    phase: &'static str,
    part: &'static str,
    elapsed: Duration,
) {
    record_phase(route, format!("{phase}.{part}").into(), elapsed, None);
}

fn record_phase(
    route: PerfRoute,
    phase: Cow<'static, str>,
    elapsed: Duration,
    clock: Option<CpuClock>,
) {
    let cpu = CpuClock::since(clock);
    with_runtime(|runtime| runtime.record_route_phase(route, &phase, elapsed));
    developer::record_route(route, Some(phase), elapsed, cpu);
}

/// Record one route metric, or do nothing when uninstalled.
pub fn record_route_metric(route: PerfRoute, metric: &str, value: f64, unit: PerfUnit) {
    with_runtime(|runtime| runtime.record_route_metric(route, metric, value, unit));
}

/// Record one phase of a gwtd operation, or do nothing when uninstalled.
pub fn record_operation_phase(operation: &str, phase: &str, elapsed: Duration) {
    with_runtime(|runtime| runtime.record_operation_phase(operation, phase, elapsed));
}

/// Record one gwtd operation measurement, or do nothing when uninstalled.
pub fn record_operation(operation: &str, elapsed: Duration, read_only: bool) {
    with_runtime(|runtime| runtime.record_operation(operation, elapsed, read_only));
    developer::record_operation(operation, elapsed);
}

/// Startup milestones occur once, rather than at a sampling frequency. Keep
/// each milestone while retaining the same disabled sink and retention policy.
pub(crate) fn record_startup_sample(record: &PerfRecord) {
    with_runtime(|runtime| {
        let _ = runtime.sink.append(record);
    });
}

/// Scope guard recording a route measurement when it drops.
///
/// Instrumented routes are full of early returns and `?` propagation; a guard
/// keeps the measurement honest without restructuring the call site.
pub struct RouteTimer {
    route: PerfRoute,
    started: Instant,
    cpu: Option<CpuClock>,
}

impl RouteTimer {
    /// Start timing `route`.
    pub fn start(route: PerfRoute) -> Self {
        let mut timer = Self::from_start(route, Instant::now());
        timer.cpu = CpuClock::start();
        timer
    }

    /// Record from a boundary captured before the work was admitted.
    pub(crate) fn from_start(route: PerfRoute, started: Instant) -> Self {
        Self {
            route,
            started,
            cpu: None,
        }
    }
}

impl Drop for RouteTimer {
    fn drop(&mut self) {
        record_route_with_cpu(self.route, self.started.elapsed(), self.cpu);
    }
}

/// Attributes the Work projection I/O of the current thread to a route or a
/// gwtd operation until it is dropped (Issue #8111 AC-1).
///
/// The interval must stay on the thread that created the guard: projection
/// I/O done elsewhere is not observed. With collection disabled the guard
/// collects nothing, so the measured path reads no extra clock.
pub struct ProjectionIoPhases {
    target: ProjectionIoTarget,
    scope: Option<ProjectionIoProfileScope>,
}

impl ProjectionIoPhases {
    /// Attribute to the phases of `route`.
    pub fn for_route(route: PerfRoute) -> Self {
        Self::start(ProjectionIoTarget::Route(route))
    }

    /// Attribute to the phases of the gwtd operation named `operation`.
    pub fn for_operation(operation: &str) -> Self {
        Self::start(ProjectionIoTarget::Operation(operation.to_string()))
    }

    /// Attribute to the Host-side phases of the gwtd operation `operation`.
    pub fn for_host_operation(operation: &str) -> Self {
        Self::start(ProjectionIoTarget::HostOperation(operation.to_string()))
    }

    fn start(target: ProjectionIoTarget) -> Self {
        Self {
            target,
            scope: is_enabled().then(ProjectionIoProfileScope::start),
        }
    }
}

impl Drop for ProjectionIoPhases {
    fn drop(&mut self) {
        let Some(scope) = self.scope.take() else {
            return;
        };
        let totals = scope.finish();
        with_runtime(|runtime| runtime.record_projection_io(&self.target, &totals));
        if let ProjectionIoTarget::Route(route) = self.target {
            for (phase, total) in totals.recorded() {
                let phase = Some(phase.name().into());
                developer::record_route(route, phase, total.elapsed, Cpu::Unattributed);
            }
        }
    }
}

/// Phase clock for one route (Issue #4283 AC-5).
///
/// Each `mark` records the span since the previous mark (or the start) as
/// `phase:<route>.<phase>`, so a route full of `?` early returns still leaves
/// the phases it completed in the perf stream. Nothing is recorded on drop:
/// the route total is the caller's `record_route`.
pub struct RoutePhaseClock {
    route: PerfRoute,
    started: Instant,
    last_mark: Instant,
    last_mark_cpu: Option<CpuClock>,
}

impl RoutePhaseClock {
    /// Start the clock for `route`.
    pub fn start(route: PerfRoute) -> Self {
        let now = Instant::now();
        Self {
            route,
            started: now,
            last_mark: now,
            last_mark_cpu: CpuClock::start(),
        }
    }

    /// Record everything the clock has seen so far as `phase`, without moving
    /// the mark.
    ///
    /// A route that spans more than one thread cannot mark its remainder: the
    /// span between the last mark and the route's own end belongs to whoever
    /// finishes it. Recording the clock's total lets a reader subtract it from
    /// `route:<route>` and see that remainder (Issue #4283 AC-5).
    pub fn mark_total(&self, phase: &'static str) {
        record_route_phase(self.route, phase, self.started.elapsed());
    }

    /// Record the span since the previous mark as `phase`.
    pub fn mark(&mut self, phase: &'static str) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_mark);
        record_phase(self.route, phase.into(), elapsed, self.last_mark_cpu);
        self.last_mark = now;
        self.last_mark_cpu = CpuClock::start();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gwt_core::{paths::gwt_logs_dir, test_support::ScopedGwtHome};

    use super::*;
    use crate::perf::summary::{read_records_from_dir, PerfFilter};

    fn read_all() -> Vec<crate::perf::summary::PerfLogRecord> {
        read_records_from_dir(&gwt_logs_dir().join("perf"), &PerfFilter::default())
            .expect("read perf records")
    }

    #[test]
    fn a_busy_detector_keeps_an_unverified_sample_after_a_bounded_wait() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime = PerfRuntime::from_config(&PerfConfig::default()).expect("runtime");
        let lock = fs::File::create(gwt_logs_dir().join("perf/detector.lock")).expect("lock file");
        fs2::FileExt::lock_exclusive(&lock).expect("hold detector");
        runtime.record_route(PerfRoute::Search, Duration::from_millis(5000));
        let records = read_all();
        assert_eq!(records.len(), 1);
        assert!(records[0].is_sample());
        assert_eq!(records[0].detector_version, None);
    }

    #[test]
    fn a_route_measurement_lands_in_the_daily_perf_log() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_route(PerfRoute::ProjectSwitch, Duration::from_millis(12));

        let records = read_all();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].target, "route:project.switch");
        assert_eq!(records[0].stream, "ui");
        assert_eq!(records[0].unit, "ms");
        assert!((records[0].value - 12.0).abs() < 1.0);
    }

    #[test]
    fn an_operation_measurement_records_its_read_or_mutation_role() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_operation("issue.view", Duration::from_millis(5), true);
        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_operation("pr.create", Duration::from_millis(5), false);

        let records = read_all();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].target, "gwtd:issue.view");
        assert_eq!(records[0].stream, "op");
        assert_eq!(records[0].role.as_deref(), Some("read"));
        assert_eq!(records[1].target, "gwtd:pr.create");
        assert_eq!(records[1].role.as_deref(), Some("mutation"));
    }

    /// Issue #4698 AC-3 / AC-4: the cold search (model load included) and its
    /// warm remainder are held to separate budgets. A warm remainder slowed past
    /// its budget is a violation even while the cold total stays within its own.
    #[test]
    fn a_slow_warm_search_violates_its_own_budget_while_the_cold_total_stays_within() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        for _ in 0..3 {
            runtime.record_route(PerfRoute::Search, Duration::from_millis(20_000));
            runtime.record_route(PerfRoute::SearchWarm, Duration::from_millis(9_000));
        }

        let violations: Vec<_> = read_all()
            .into_iter()
            .filter(|record| record.is_violation())
            .collect();
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].target, "route:search.warm");
        assert_eq!(violations[0].budget, Some(8_000.0));
    }

    #[test]
    fn a_sustained_overage_writes_a_violation_next_to_the_samples() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        for _ in 0..3 {
            runtime.record_route(PerfRoute::PaneClose, Duration::from_millis(400));
        }

        let records = read_all();
        assert_eq!(
            records.iter().filter(|record| record.is_sample()).count(),
            3
        );
        let violations: Vec<_> = records
            .iter()
            .filter(|record| record.is_violation())
            .collect();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].target, "route:pane.close");
        assert_eq!(violations[0].budget, Some(100.0));
        assert_eq!(violations[0].consecutive_count, Some(3));
    }

    /// Issue #8111 AC-1: Work projection I/O lands as unbudgeted phases of the
    /// operation or route that contained it, one sample per phase that ran.
    #[test]
    fn projection_io_lands_as_phases_of_its_operation_and_route() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, save_workspace_work_items_projection_to_path,
            WorkItemsProjection,
        };

        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");
        let works = home.path().join("fixture/project-state/works.json");
        let projection = WorkItemsProjection::empty(gwt_core::timestamp::UtcTimestamp::now());

        let scope = ProjectionIoProfileScope::start();
        save_workspace_work_items_projection_to_path(&works, &projection).expect("save");
        load_workspace_work_items_from_path(&works).expect("load");
        let totals = scope.finish();
        runtime.record_projection_io(
            &ProjectionIoTarget::Operation("workspace.update".to_string()),
            &totals,
        );
        runtime.record_projection_io(
            &ProjectionIoTarget::HostOperation("workspace.update".to_string()),
            &totals,
        );
        runtime.record_projection_io(
            &ProjectionIoTarget::Route(PerfRoute::WorkEventsIngest),
            &totals,
        );
        runtime.record_projection_io(
            &ProjectionIoTarget::Route(PerfRoute::Startup),
            &ProjectionIoTotals::default(),
        );

        let records = read_all();
        assert!(records.iter().all(|record| record.is_sample()));
        assert_eq!(
            records
                .iter()
                .map(|record| (record.stream.as_str(), record.target.as_str()))
                .collect::<Vec<_>>(),
            [
                ("op", "phase:gwtd:workspace.update.projection_load"),
                ("op", "phase:gwtd:workspace.update.projection_save"),
                ("op", "phase:gwtd:workspace.update.host_projection_load"),
                ("op", "phase:gwtd:workspace.update.host_projection_save"),
                ("ui", "phase:work_events.ingest.projection_load"),
                ("ui", "phase:work_events.ingest.projection_save"),
            ],
            "only the phases that ran, and nothing for an interval without projection I/O"
        );
        for record in &records {
            assert_eq!(
                crate::perf::summary::budget_for_target(
                    &record.target,
                    record.role.as_deref(),
                    runtime.budgets()
                ),
                None,
                "phases carry no budget of their own"
            );
        }
    }

    /// Issue #4283 AC-5: the pane-create route records which preparation
    /// phase was dominant, so the next regression is attributed from the perf
    /// stream instead of guessed. Phases are unbudgeted: a slow phase never
    /// produces a violation of its own — the route total already does.
    #[test]
    fn route_phases_land_as_unbudgeted_samples_next_to_the_route() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        for _ in 0..3 {
            runtime.record_route_phase(
                PerfRoute::PaneCreate,
                "runner_health",
                Duration::from_millis(12_000),
            );
        }

        let records = read_all();
        assert_eq!(records.len(), 3, "three samples, no violation");
        assert!(records.iter().all(|record| record.is_sample()));
        assert_eq!(records[0].target, "phase:pane.create.runner_health");
        assert_eq!(records[0].stream, "ui");
        assert_eq!(records[0].unit, "ms");
        assert!((records[0].value - 12_000.0).abs() < 1.0);
        assert_eq!(
            crate::perf::summary::budget_for_target(&records[0].target, None, runtime.budgets()),
            None,
            "phases carry no budget of their own"
        );
    }

    /// Issue #4397 AC-4: the intake state size and the per-pass re-derivation
    /// count land beside the route as unbudgeted samples in their own unit.
    #[test]
    fn route_metrics_land_as_unbudgeted_samples_in_their_unit() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        runtime.record_route_metric(
            PerfRoute::WorkEventsIngest,
            "state_bytes",
            4096.0,
            PerfUnit::Bytes,
        );
        runtime.record_route_metric(
            PerfRoute::WorkEventsIngest,
            "sources_rederived",
            40.0,
            PerfUnit::Count,
        );

        let records = read_all();
        assert_eq!(records.len(), 2, "two samples, no violation");
        assert_eq!(records[0].target, "metric:work_events.ingest.state_bytes");
        assert_eq!(records[0].unit, "bytes");
        assert_eq!(
            records[1].target,
            "metric:work_events.ingest.sources_rederived"
        );
        assert_eq!(records[1].unit, "count");
        assert!((records[1].value - 40.0).abs() < f64::EPSILON);
        assert_eq!(
            crate::perf::summary::budget_for_target(&records[0].target, None, runtime.budgets()),
            None,
            "metrics carry no budget"
        );
    }

    #[test]
    fn a_phase_clock_records_each_mark_as_the_span_since_the_previous_mark() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        assert!(install(&PerfConfig::default()) || is_installed());

        // Start the clock in the past instead of sleeping: the first span and
        // the total are then at least `HEAD_START` however fast the host is.
        const HEAD_START: Duration = Duration::from_secs(5);
        let mut clock = RoutePhaseClock::start(PerfRoute::PaneCreate);
        let initial_mark = clock
            .started
            .checked_sub(HEAD_START)
            .expect("the monotonic clock is past the head start");
        clock.started = initial_mark;
        clock.last_mark = initial_mark;
        clock.mark("worktree");
        let first_mark = clock.last_mark;
        clock.mark("docker");
        let second_mark = clock.last_mark;

        let records: Vec<_> = read_all()
            .into_iter()
            .filter(|record| record.target.starts_with("phase:pane.create."))
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].target, "phase:pane.create.worktree");
        let first_span_ms = first_mark.duration_since(initial_mark).as_secs_f64() * 1000.0;
        assert!((records[0].value - first_span_ms).abs() < 1e-6);
        assert_eq!(records[1].target, "phase:pane.create.docker");
        let second_span_ms = second_mark.duration_since(first_mark).as_secs_f64() * 1000.0;
        assert!(
            (records[1].value - second_span_ms).abs() < 1e-6,
            "second mark spans only its own step"
        );

        // Issue #4283 AC-5: the route ends on another thread, so the clock also
        // reports its own total — what a reader subtracts from the route to see
        // the hand-back it cannot mark.
        clock.mark_total("launch_thread");
        let total = read_all()
            .into_iter()
            .find(|record| record.target == "phase:pane.create.launch_thread")
            .expect("total sample");
        assert!(
            total.value >= HEAD_START.as_secs_f64() * 1000.0,
            "the total spans every mark, not just the last one: {}",
            total.value
        );
    }

    #[test]
    fn a_single_spike_records_a_sample_but_no_violation() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        runtime.record_route(PerfRoute::PaneClose, Duration::from_millis(400));

        let records = read_all();
        assert_eq!(records.len(), 1);
        assert!(records[0].is_sample());
    }

    /// Issue #4145: a short-lived `gwtd` invocation must leave a HOME the GUI
    /// has never collected in byte-identical. `workspace_cli_test.rs` asserts
    /// exactly this for every forwarded `workspace.update`, so the append-only
    /// sink is what keeps that contract intact.
    #[test]
    fn the_append_only_sink_never_establishes_the_perf_log() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime = PerfRuntime::appending_to_established_log(&PerfConfig::default())
            .expect("perf runtime");

        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_operation("workspace.update", Duration::from_millis(35), false);
        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_route(PerfRoute::ProjectSwitch, Duration::from_millis(12));

        assert!(!runtime.is_enabled());
        assert!(
            !gwt_logs_dir().join("perf").exists(),
            "gwtd must never bring the perf log into existence"
        );
    }

    /// Once the GUI has established collection, the same append-only sink does
    /// record — otherwise the `op` stream would be permanently empty.
    #[test]
    fn the_append_only_sink_records_into_an_established_perf_log() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        fs::create_dir_all(gwt_logs_dir().join("perf")).expect("establish perf log");
        let mut runtime = PerfRuntime::appending_to_established_log(&PerfConfig::default())
            .expect("perf runtime");

        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_operation("issue.view", Duration::from_millis(9), true);

        assert!(runtime.is_enabled());
        let records = read_all();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].target, "gwtd:issue.view");
        assert_eq!(records[0].role.as_deref(), Some("read"));
    }

    #[test]
    fn the_kill_switch_stops_collection_without_creating_the_log_directory() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime = PerfRuntime::from_config(&PerfConfig {
            enabled: false,
            ..PerfConfig::default()
        })
        .expect("create disabled perf runtime");

        runtime.record_route(PerfRoute::Startup, Duration::from_millis(900));
        // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
        runtime.record_operation("issue.view", Duration::from_millis(5), true);

        assert!(!runtime.is_enabled());
        assert!(!gwt_logs_dir().join("perf").exists());
    }

    /// SPEC always-on-performance-measurement AC-019.
    #[test]
    fn a_running_collector_stops_and_resumes_with_the_saved_setting() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");
        let record = |runtime: &mut PerfRuntime| {
            // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
            runtime.record_operation("issue.view", Duration::from_millis(9), true);
            read_all().len()
        };
        assert_eq!(record(&mut runtime), 1);

        runtime
            .reconfigure(&PerfConfig {
                enabled: false,
                ..PerfConfig::default()
            })
            .expect("stop");
        assert!(!runtime.is_enabled());
        assert_eq!(record(&mut runtime), 1, "existing records stay, no new one");

        runtime
            .reconfigure(&PerfConfig::default())
            .expect("start again");
        assert_eq!(record(&mut runtime), 2);
    }

    #[test]
    fn configured_budget_overrides_reach_the_recorded_violation() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut config = PerfConfig::default();
        config.budgets.ui_response_ms = Some(10.0);
        let mut runtime = PerfRuntime::from_config(&config).expect("create perf runtime");

        for _ in 0..3 {
            // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
            runtime.record_route(PerfRoute::ProjectSwitch, Duration::from_millis(50));
        }

        let violation = read_all()
            .into_iter()
            .find(|record| record.is_violation())
            .expect("override budget must be enforced");
        assert_eq!(violation.budget, Some(10.0));
    }

    #[test]
    fn collection_stays_inside_its_own_cpu_budget_over_a_burst() {
        let home = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(home.path());
        let mut runtime =
            PerfRuntime::from_config(&PerfConfig::default()).expect("create perf runtime");

        let started = gwt_core::test_support::thread_cpu_time();
        for _ in 0..2_000 {
            // test-hygiene: allow-short-duration synthetic measurement value recorded as data; nothing waits on it
            runtime.record_route(PerfRoute::PromptSend, Duration::from_millis(1));
        }
        let used = gwt_core::test_support::thread_cpu_time() - started;

        let perf_dir = gwt_logs_dir().join("perf");
        assert!(perf_dir.exists());
        assert!(
            fs::read_dir(&perf_dir).expect("read perf dir").count() >= 1,
            "the burst must have produced a daily log"
        );
        assert!(
            used < Duration::from_secs(20),
            "2000 samples used {used:?} of CPU; collection must stay cheap"
        );
    }
}
