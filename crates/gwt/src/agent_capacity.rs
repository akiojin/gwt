//! Machine-wide measured admission recommendations (SPEC #3200, Issue #3620).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::session_inventory::{MachineSessionInventory, MachineSessionRole};
use serde::{Deserialize, Serialize};

const SNAPSHOT_TTL_SECS: u64 = 30;
const TARGET_TTL_SECS: u64 = 600;
/// A target walk costs its whole tick budget, and the measured sizes of build
/// output change slowly. Rest this many times as long as one round of walks
/// took before measuring again, instead of walking large targets all the time
/// (Issue #8121).
const TARGET_WALK_REST_FACTOR: u64 = 10;
/// A measurement is never older than twice this.
const TARGET_REMEASURE_MAX_SECS: u64 = 3_600;
const RAM_FLOOR_BYTES: u64 = 512 * 1024 * 1024;
const SCAN_ENTRIES_PER_REFRESH: usize = 2_048;
const SCAN_TIME_PER_REFRESH: Duration = Duration::from_millis(20);
/// Nobody waits for a target that was measured before, or for one beside the
/// projects', so those walks take this part of a refresh (Issue #8121).
const QUIET_SCAN_PART: u32 = 4;
pub const CAPACITY_TICK_INTERVAL: Duration = Duration::from_secs(5);
/// Whether the person changed how much runs at once since the last look.
static CHANGED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Look again now, so that every open screen shows the new number at once.
pub(crate) fn look_now() {
    let (changed, told) = &CHANGED;
    *changed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    told.notify_all();
}

/// Wait until it is time to look again.
pub fn wait_for_next_look() {
    let (changed, told) = &CHANGED;
    let changed = changed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut changed, _) = told
        .wait_timeout_while(changed, CAPACITY_TICK_INTERVAL, |changed| !*changed)
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *changed = false;
}
const MACHINE_REFRESH_SECS: u64 = 10;
const MAX_REASON_CHARS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CapacityConstraint {
    pub resource: String,
    pub capacity: Option<usize>,
    pub binding: bool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentCapacity {
    pub measurement_complete: bool,
    pub machine_budget: Option<usize>,
    pub recommended_worker_limit: usize,
    pub recommended_implementation_count: usize,
    pub recommended_total_count: usize,
    pub machine_live_agents: usize,
    pub own_live_agents: usize,
    pub own_pm_agents: usize,
    pub own_implementation_agents: usize,
    pub own_review_agents: usize,
    pub own_untracked_workers: usize,
    pub other_live_agents: usize,
    pub other_pm_agents: usize,
    pub other_implementation_agents: usize,
    pub other_review_agents: usize,
    pub gui_cpu_millicores: u64,
    pub constraints: Vec<CapacityConstraint>,
    pub limiting_constraint: String,
    pub reason: String,
    #[serde(default)]
    pub observed_at: Option<u64>,
    #[serde(default)]
    pub expires_at: Option<u64>,
    /// The machine is about to run out of memory, so nothing starts, whatever
    /// the limit (issue-monitor-autonomous-mode FR-091).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memory_critical: bool,
}

impl AgentCapacity {
    pub fn is_fresh(&self) -> bool {
        match (self.observed_at, self.expires_at) {
            (None, None) => self.measurement_complete,
            (Some(observed), Some(expires)) => fresh(observed, expires, epoch_seconds()),
            _ => false,
        }
    }

    /// The workers this computer's load leaves room for (work-slots FR-005).
    /// While a part cannot be measured, the parts that are decide: one record
    /// nobody can read is no reason to work as if the computer were idle.
    /// `None` without any current measurement.
    pub(crate) fn measured_worker_limit(&self) -> Option<usize> {
        let budget = self.measured_budget();
        if self.measurement_complete && self.is_fresh() {
            return Some(self.recommended_worker_limit);
        }
        Some(workers_within(
            budget?.saturating_sub(self.other_live_agents),
            self.own_pm_agents,
            self.own_untracked_workers,
        ))
    }

    /// The processes this computer has room for, by the parts that could be
    /// measured. `None` without any current measurement.
    pub(crate) fn measured_budget(&self) -> Option<usize> {
        if !self.is_fresh() {
            return None;
        }
        if self.measurement_complete {
            return self.machine_budget;
        }
        (self.constraints.iter())
            .filter_map(|row| row.capacity)
            .min()
    }

    /// Who works on this computer outside the tasks of this project.
    pub(crate) fn workers_outside(&self) -> usize {
        self.other_live_agents
            .saturating_sub(self.other_pm_agents)
            .saturating_add(self.own_untracked_workers)
    }
}

/// What is left for the scheduler of a project's share of the machine, with a
/// place kept for its Project Manager.
fn workers_within(total: usize, pm: usize, untracked: usize) -> usize {
    total.saturating_sub(pm.max(1)).saturating_sub(untracked)
}

/// Worker-prepared capacity overlay. The GUI applies only these three fields;
/// prefs, repository identity, snapshot reads and reduction reporting stay here.
#[derive(Clone, Debug)]
pub struct CapacityUpdate {
    pub capacity: AgentCapacity,
    pub limits: Option<(usize, Option<usize>)>,
    fresh: bool,
}

impl CapacityUpdate {
    pub fn from_status(status: &crate::SchedulerStatusView) -> Self {
        Self {
            capacity: status.agent_capacity.clone(),
            limits: Some((status.max_active_agents, status.max_active_agents_override)),
            fresh: status.agent_capacity.is_fresh(),
        }
    }

    /// Derive one project's update from the census its tick already read.
    pub fn read_from(
        census: &CapacityCensus,
        project_root: &Path,
        previous: Option<&Self>,
    ) -> Self {
        Self::read_with(project_root, previous, |root| {
            census.project_capacity(root, &BTreeSet::new(), 0)
        })
    }

    pub fn read_with(
        project_root: &Path,
        previous: Option<&Self>,
        read_capacity: impl FnOnce(&Path) -> AgentCapacity,
    ) -> Self {
        let capacity = read_capacity(project_root);
        let fresh = capacity.is_fresh();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project_root);
        let kept = KeptMonitor::stamp(&prefs_path);
        if let Some(limits) = KeptMonitor::limits(&prefs_path, kept.as_ref(), &capacity) {
            return Self {
                capacity,
                limits: Some(limits),
                fresh,
            };
        }
        let monitor = match crate::load_scheduler_prefs(&prefs_path).and_then(|prefs| {
            let roster_owned = prefs.agent_roster.is_some();
            let policy = crate::machine_agent_settings::ensure_migrated()?;
            let mut monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
            monitor.apply_machine_policy(&policy);
            Ok((monitor, roster_owned))
        }) {
            Ok(monitor) => Some(monitor),
            Err(error) => {
                tracing::warn!(%error, "capacity display could not read Monitor prefs; retaining last valid mode");
                previous.and_then(|value| value.limits).map(|(_, manual)| {
                    let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
                    monitor.set_max_active_agents_override(manual);
                    (monitor, false)
                })
            }
        };
        let limits = monitor.map(|(mut monitor, roster_owned)| {
            if !roster_owned && monitor.max_active_agents_policy().0.is_none() {
                if let Some((limit, _)) = previous.and_then(|value| value.limits) {
                    monitor.config.max_active = limit;
                }
            }
            monitor.set_agent_capacity_for_project(project_root, capacity.clone());
            let limits = limits_of(&monitor);
            if let Some(stamp) = kept.filter(|_| roster_owned) {
                KeptMonitor::keep(prefs_path, stamp, monitor);
            }
            limits
        });
        Self {
            capacity,
            limits,
            fresh,
        }
    }

    /// Sensor renewal alone is not a display change. Compare freshness as
    /// observed at sampling time, so a renewed sample never creates a false
    /// expiry transition when the previous timestamp eventually ages out.
    pub fn changed_from(&self, previous: Option<&Self>) -> bool {
        let Some(previous) = previous else {
            return true;
        };
        let mut before = previous.capacity.clone();
        before.observed_at = self.capacity.observed_at;
        before.expires_at = self.capacity.expires_at;
        self.fresh != previous.fresh || self.limits != previous.limits || self.capacity != before
    }
}

fn limits_of(monitor: &crate::SchedulerState) -> (usize, Option<usize>) {
    (
        monitor.effective_max_active_agents(),
        monitor.max_active_agents_policy().0,
    )
}

/// A project's settings as this process last read them for its limits. The
/// machine is measured again all the time; the settings change when somebody
/// changes them, and reading a long history for each measurement was a good part
/// of an idle host's work (Issue #8631).
struct KeptMonitor {
    path: PathBuf,
    stamp: MonitorStamp,
    monitor: crate::SchedulerState,
}

#[derive(PartialEq)]
struct MonitorStamp {
    files: crate::agent_registry::GenerationFiles,
    policy: crate::machine_agent_settings::Policy,
}

static KEPT_MONITORS: Mutex<Vec<KeptMonitor>> = Mutex::new(Vec::new());

impl KeptMonitor {
    const PROJECTS: usize = 32;

    fn all() -> std::sync::MutexGuard<'static, Vec<Self>> {
        KEPT_MONITORS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn stamp(path: &Path) -> Option<MonitorStamp> {
        Some(MonitorStamp {
            files: crate::agent_registry::GenerationFiles::of_project(path)?,
            policy: crate::machine_agent_settings::load().ok()??,
        })
    }

    fn limits(
        path: &Path,
        stamp: Option<&MonitorStamp>,
        capacity: &AgentCapacity,
    ) -> Option<(usize, Option<usize>)> {
        let mut kept = Self::all();
        let known = kept.iter_mut().find(|known| known.path == path)?;
        if Some(&known.stamp) != stamp {
            return None;
        }
        // With a list of agents the measurement lowers no saved number, so
        // there is no reduction to report here.
        known.monitor.set_agent_capacity(capacity.clone());
        Some(limits_of(&known.monitor))
    }

    fn keep(path: PathBuf, stamp: MonitorStamp, monitor: crate::SchedulerState) {
        let mut kept = Self::all();
        kept.retain(|known| known.path != path);
        if kept.len() >= Self::PROJECTS {
            kept.remove(0);
        }
        kept.push(Self {
            path,
            stamp,
            monitor,
        });
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[test]
    fn capacity_notifications_ignore_renewal_and_publish_expiry_or_mode_changes() {
        let previous = CapacityUpdate {
            capacity: AgentCapacity {
                measurement_complete: true,
                observed_at: Some(100),
                expires_at: Some(130),
                ..Default::default()
            },
            limits: Some((3, None)),
            fresh: true,
        };
        let mut renewed = previous.clone();
        renewed.capacity.observed_at = Some(110);
        renewed.capacity.expires_at = Some(140);
        assert!(!renewed.changed_from(Some(&previous)));
        renewed.fresh = false;
        assert!(renewed.changed_from(Some(&previous)));
        renewed.fresh = true;
        renewed.limits = Some((3, Some(3)));
        assert!(renewed.changed_from(Some(&previous)));
        assert!(renewed.changed_from(None));
    }

    #[test]
    fn roster_capacity_overlay_follows_machine_auto_and_retains_mode_on_read_failure() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let prefs = crate::SchedulerPrefs {
            agent_roster: Some(
                serde_json::from_value(serde_json::json!({
                    "schema_version": 1, "revision": 1,
                    "members": [{
                        "agent_member_id": "00000000-0000-4000-8000-000000006732",
                        "name": "Ada", "enabled": true, "agent_id": "codex",
                        "created_at": "2026-11-04T00:00:00Z"
                    }, {
                        "agent_member_id": "00000000-0000-4000-8000-000000006733",
                        "name": "Bob", "enabled": true, "agent_id": "codex",
                        "created_at": "2026-11-04T00:00:00Z"
                    }]
                }))
                .unwrap(),
            ),
            max_active_agents_mode: crate::scheduler::SchedulerMaxActiveMode::Manual,
            max_active_agents: 2,
            ..Default::default()
        };
        crate::save_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root), &prefs)
            .unwrap();
        let sample = AgentCapacity {
            measurement_complete: true,
            recommended_worker_limit: 2,
            ..Default::default()
        };
        let source = crate::scheduler::SchedulerMaxActiveChangeSource::Gui;
        crate::machine_agent_settings::set(Some(1), source, "2026-11-04T00:00:00Z").unwrap();
        let manual = CapacityUpdate::read_with(&root, None, |_| sample.clone());
        assert_eq!(manual.limits, Some((1, Some(1))));
        crate::machine_agent_settings::set_workers(Some(2), Some(true), "2026-11-04T00:00:01Z")
            .unwrap();
        let auto = CapacityUpdate::read_with(&root, Some(&manual), |_| sample.clone());
        assert_eq!(
            auto.limits,
            Some((2, None)),
            "roster Manual prefs cannot undo machine Auto"
        );

        let policy_path = crate::machine_agent_settings::path();
        std::fs::write(&policy_path, b"corrupt").unwrap();
        let recovered = CapacityUpdate::read_with(&root, Some(&manual), |_| sample.clone());
        assert_eq!(
            recovered.limits, auto.limits,
            "the last good copy answers for an unreadable policy"
        );
        std::fs::write(policy_path.with_extension("last-good.json"), b"corrupt").unwrap();
        let retained = CapacityUpdate::read_with(&root, Some(&manual), |_| sample.clone());
        assert_eq!(
            retained.limits, manual.limits,
            "an unreadable policy retains the accepted mode"
        );
        let unknown = CapacityUpdate::read_with(&root, None, |_| sample);
        assert_eq!(
            unknown.limits, None,
            "an unreadable policy is not confirmed Auto"
        );
    }

    /// Issue #8631: a measurement every few seconds read the whole history of
    /// every project for two numbers that only a change of settings moves.
    #[test]
    fn limits_follow_the_settings_and_the_measurement_without_reading_the_history_again() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let member = |name: &str, last: u8| {
            serde_json::json!({
                "agent_member_id": format!("00000000-0000-4000-8000-00000000673{last}"),
                "name": name, "enabled": true, "agent_id": "codex",
                "created_at": "2026-11-04T00:00:00Z"
            })
        };
        let roster = serde_json::json!({
            "schema_version": 1, "revision": 1,
            "members": [member("Ada", 2), member("Bob", 3)]
        });
        let prefs = crate::SchedulerPrefs {
            agent_roster: Some(serde_json::from_value(roster).unwrap()),
            ..Default::default()
        };
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        crate::agent_registry::ensure_active_for_project(&root).unwrap();
        let source = crate::scheduler::SchedulerMaxActiveChangeSource::Gui;
        crate::machine_agent_settings::set(Some(1), source, "2026-11-04T00:00:00Z").unwrap();
        // A file that was written a moment ago is read again.
        while KeptMonitor::stamp(&path).is_none() {
            std::thread::yield_now();
        }
        let sample = |limit| AgentCapacity {
            measurement_complete: true,
            recommended_worker_limit: limit,
            ..Default::default()
        };
        let limits = |limit| CapacityUpdate::read_with(&root, None, |_| sample(limit)).limits;
        let kept = |path: &Path| {
            let stamp = KeptMonitor::stamp(path);
            KeptMonitor::limits(path, stamp.as_ref(), &sample(2)).is_some()
        };
        let first = limits(2);
        assert_eq!(first, Some((1, Some(1))));
        assert!(kept(&path));
        assert_eq!(limits(2), first);

        crate::machine_agent_settings::set_workers(Some(2), Some(true), "2026-11-04T00:00:01Z")
            .unwrap();
        assert!(!kept(&path));
        assert_eq!(limits(2), Some((2, None)));
        assert_eq!(
            limits(1),
            Some((1, None)),
            "a lower measurement counts at once"
        );
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.merged_issues.push(8631);
            Ok(())
        })
        .unwrap();
        assert!(!kept(&path));
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct MachineCapacitySnapshot {
    observed_at: u64,
    expires_at: u64,
    sample_completed_at: u64,
    performance_cores: Option<usize>,
    gui_cpu_millicores: Option<u64>,
    available_ram_bytes: Option<u64>,
    memory_critical: bool,
    per_agent_ram_bytes: u64,
    free_disk_bytes: Option<u64>,
    targets: BTreeMap<PathBuf, TargetMeasurement>,
    inventory: MachineSessionInventory,
    diagnostics: Vec<String>,
    machine_budget: Option<usize>,
    constraints: Vec<CapacityConstraint>,
    projects: BTreeMap<PathBuf, ProjectConsumption>,
    disk_observations: BTreeMap<PathBuf, DiskMeasurement>,
    gui_identities: BTreeSet<(u32, u64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ProjectConsumption {
    total: usize,
    pm: usize,
    implementation: usize,
    review: usize,
    monitor_workers: usize,
    untracked_workers: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TargetMeasurement {
    bytes: u64,
    observed_at: u64,
    /// Short lease renewed while a refresh walk of the same path advances.
    #[serde(default)]
    refreshed_until: u64,
    /// Ticks this measurement's walk spent scanning.
    #[serde(default)]
    walk_ticks: u64,
    /// Rest before the next walk; zero in files of older versions.
    #[serde(default)]
    remeasure_after: u64,
    /// When a refresh last asked for this target; zero in files of older versions.
    #[serde(default)]
    last_requested_at: u64,
}

impl TargetMeasurement {
    fn remeasure_after(&self) -> u64 {
        self.remeasure_after.max(TARGET_TTL_SECS / 2)
    }

    /// End of the TTL itself, without a refresh lease.
    fn expires_at(&self) -> u64 {
        self.observed_at
            .saturating_add(self.remeasure_after().saturating_mul(2))
    }

    /// A long rest is only for a target that stays in use. After the plain TTL
    /// without a request, its files may have changed unseen, also when the same
    /// project opens again.
    fn in_use(&self, now: u64) -> bool {
        now < self
            .observed_at
            .max(self.last_requested_at)
            .saturating_add(TARGET_TTL_SECS)
    }

    /// TTL from completion, extended only by a live refresh lease.
    fn valid_until(&self) -> u64 {
        self.expires_at().max(self.refreshed_until)
    }
}

/// Rest between rounds of target walks, from what the last round cost.
fn target_remeasure_after(round_ticks: u64) -> u64 {
    round_ticks
        .saturating_mul(CAPACITY_TICK_INTERVAL.as_secs())
        .saturating_mul(TARGET_WALK_REST_FACTOR)
        .clamp(TARGET_TTL_SECS / 2, TARGET_REMEASURE_MAX_SECS)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskMeasurement {
    available_bytes: u64,
    observed_at: u64,
}

fn merge_disk_observations(
    mut previous: BTreeMap<PathBuf, DiskMeasurement>,
    updates: BTreeMap<PathBuf, Option<u64>>,
    now: u64,
) -> BTreeMap<PathBuf, DiskMeasurement> {
    previous.retain(|_, sample| {
        fresh(
            sample.observed_at,
            sample.observed_at.saturating_add(SNAPSHOT_TTL_SECS),
            now,
        )
    });
    for (path, bytes) in updates {
        if let Some(available_bytes) = bytes {
            previous.insert(
                path,
                DiskMeasurement {
                    available_bytes,
                    observed_at: now,
                },
            );
        } else {
            previous.remove(&path);
        }
    }
    previous
}

fn reusable_machine_sample(observed_at: u64, elapsed: Duration, now: u64) -> bool {
    observed_at <= now
        && now - observed_at < SNAPSHOT_TTL_SECS
        && elapsed < Duration::from_secs(MACHINE_REFRESH_SECS)
}

#[derive(Default)]
struct Inputs {
    cores: Option<usize>,
    gui: Option<u64>,
    ram: Option<u64>,
    ram_per_agent: u64,
    disk: Option<u64>,
    target: Option<u64>,
    live: usize,
    other: usize,
    pm: usize,
    untracked: usize,
    reviews: usize,
    inventory_complete: bool,
}

fn calculate(input: &Inputs) -> AgentCapacity {
    let cpu = input.cores.zip(input.gui).map(|(cores, gui)| {
        ((cores as u64).saturating_mul(1_000).saturating_sub(gui) / 1_000) as usize
    });
    let ram = input.ram.filter(|_| input.ram_per_agent > 0).map(|bytes| {
        input
            .live
            .saturating_add(usize::try_from(bytes / input.ram_per_agent).unwrap_or(usize::MAX))
    });
    let disk = input.disk.zip(input.target).map(|(free, target)| {
        if target == 0 {
            return usize::MAX;
        }
        input
            .live
            .saturating_add(usize::try_from(free / target).unwrap_or(usize::MAX))
    });
    let complete = input.inventory_complete && cpu.is_some() && ram.is_some() && disk.is_some();
    let budget = complete.then(|| cpu.unwrap().min(ram.unwrap()).min(disk.unwrap()));
    let constraints = [
        (
            "cpu",
            cpu,
            format!(
                "P cores {}; GUI {}",
                input
                    .cores
                    .map(|cores| cores.to_string())
                    .unwrap_or_else(|| "unavailable".to_string()),
                input
                    .gui
                    .map(|cpu| format!("{:.2} cores", cpu as f64 / 1_000.0))
                    .unwrap_or_else(|| "unavailable".to_string())
            ),
        ),
        (
            "ram",
            ram,
            format!(
                "available RAM {}; per-agent {}; live {}",
                format_bytes(input.ram),
                format_bytes(Some(input.ram_per_agent)),
                input.live
            ),
        ),
        (
            "disk",
            disk,
            format!(
                "free disk {}; measured target {}; live {}{}",
                format_bytes(input.disk),
                format_bytes(input.target),
                input.live,
                if input.target == Some(0) {
                    "; no additional target storage required"
                } else {
                    ""
                }
            ),
        ),
    ]
    .into_iter()
    .map(|(resource, capacity, reason)| CapacityConstraint {
        resource: resource.to_string(),
        capacity,
        binding: budget.is_some() && budget == capacity,
        reason,
    })
    .collect::<Vec<_>>();
    let limiting_constraint = constraints
        .iter()
        .filter(|row| row.binding)
        .map(|row| row.resource.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let total = budget.unwrap_or(0).saturating_sub(input.other);
    let pm_reserve = input.pm.max(1);
    let workers = workers_within(total, input.pm, input.untracked);
    let missing = constraints
        .iter()
        .filter(|row| row.capacity.is_none())
        .map(|row| row.resource.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let reason = format!(
        "{}; other={}; own_pm={}; pm_reserve={}; own_untracked={}; monitor_reviews={}",
        if complete {
            "measured on this computer".to_string()
        } else {
            format!(
                "measurement_unavailable: {}; inventory_complete={}",
                missing, input.inventory_complete
            )
        },
        input.other,
        input.pm,
        pm_reserve,
        input.untracked,
        input.reviews
    );
    AgentCapacity {
        measurement_complete: complete,
        machine_budget: budget,
        recommended_worker_limit: workers,
        recommended_implementation_count: workers.saturating_sub(input.reviews),
        recommended_total_count: total,
        machine_live_agents: input.live,
        own_live_agents: input.live.saturating_sub(input.other),
        own_pm_agents: input.pm,
        other_live_agents: input.other,
        own_untracked_workers: input.untracked,
        gui_cpu_millicores: input.gui.unwrap_or(0),
        constraints,
        limiting_constraint,
        reason,
        ..AgentCapacity::default()
    }
}

fn epoch_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn format_bytes(bytes: Option<u64>) -> String {
    bytes
        .map(|bytes| format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn normalized(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn snapshot_path() -> PathBuf {
    capacity_directory().join("agent-capacity.json")
}

fn capacity_directory() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state")
}

fn read_snapshot(path: &Path) -> io::Result<MachineCapacitySnapshot> {
    serde_json::from_slice(&std::fs::read(path)?).map_err(io::Error::other)
}

fn read_current_machine_snapshot() -> io::Result<Option<MachineCapacitySnapshot>> {
    let snapshot = match read_snapshot(&snapshot_path()) {
        Ok(snapshot) => snapshot,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let now = epoch_seconds();
    let current = fresh(snapshot.observed_at, snapshot.expires_at, now)
        && now.saturating_sub(snapshot.observed_at) < SNAPSHOT_TTL_SECS;
    Ok(current.then_some(snapshot))
}

/// Get the measured machine ceiling. Admission checks current live identities
/// under the spawn lock because processes may have started since this sample.
pub(crate) fn fresh_machine_budget() -> Option<usize> {
    read_current_machine_snapshot()
        .ok()
        .flatten()
        .filter(|snapshot| snapshot.inventory.uncertainties.is_empty())
        .and_then(|snapshot| snapshot.machine_budget)
}

/// Whether memory and disk have room for one more process beside `running`.
/// The processor is left out: agents that only wait do not use it.
pub(crate) fn has_room_beside(running: usize) -> bool {
    let Some(snapshot) = read_current_machine_snapshot().ok().flatten() else {
        return false;
    };
    !snapshot.memory_critical
        && ["ram", "disk"].iter().all(|resource| {
            (snapshot.constraints.iter())
                .find(|row| row.resource == *resource)
                .and_then(|row| row.capacity)
                .is_some_and(|capacity| capacity > running)
        })
}

/// The current machine sample: when it was taken, and whether memory was about
/// to run out. `None` without a current sample.
pub(crate) fn machine_memory_sample() -> Option<(u64, bool)> {
    read_current_machine_snapshot()
        .ok()
        .flatten()
        .map(|snapshot| (snapshot.observed_at, snapshot.memory_critical))
}

/// Free memory below which a machine without its own danger signal counts as
/// about to run out: 1/32 of it, between 256 MiB and 1 GiB.
fn memory_reserve_bytes(total: u64) -> u64 {
    (total / 32).clamp(1 << 28, 1 << 30)
}

#[cfg(test)]
thread_local! {
    static MEMORY_IS_CRITICAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn memory_is_critical(level: Option<u32>, total: u64, available: u64) -> bool {
    #[cfg(test)]
    if MEMORY_IS_CRITICAL.get() {
        return true;
    }
    match level {
        // macOS: 1 normal, 2 warning, 4 critical. Its free memory alone says
        // little, because the system compresses and swaps.
        Some(level) => level >= 4,
        None => total > 0 && available < memory_reserve_bytes(total),
    }
}

fn fresh(observed_at: u64, expires_at: u64, now: u64) -> bool {
    observed_at <= now && now < expires_at
}

/// Read the shared census only. Missing, expired or uncertain observations
/// remain incomplete; Monitor admission retains its previously accepted limit.
pub fn project_capacity(
    project_root: &Path,
    monitored_session_ids: &BTreeSet<String>,
    own_monitor_review_count: usize,
) -> AgentCapacity {
    CapacityCensus::read().project_capacity(
        project_root,
        monitored_session_ids,
        own_monitor_review_count,
    )
}

/// The shared census as one tick read it. Every open project derives its own
/// capacity from the same bytes, so the tick decodes them once (Issue #8121).
pub struct CapacityCensus(io::Result<MachineCapacitySnapshot>);

impl CapacityCensus {
    pub fn read() -> Self {
        Self(read_snapshot(&snapshot_path()))
    }

    pub fn project_capacity(
        &self,
        project_root: &Path,
        monitored_session_ids: &BTreeSet<String>,
        own_monitor_review_count: usize,
    ) -> AgentCapacity {
        match &self.0 {
            Ok(snapshot) => project_capacity_at(
                snapshot,
                project_root,
                monitored_session_ids,
                own_monitor_review_count,
                epoch_seconds(),
            ),
            Err(error) => AgentCapacity {
                reason: format!("snapshot_unavailable: {error}"),
                ..AgentCapacity::default()
            },
        }
    }
}

/// The sessions of the project at `root`, and all the others.
fn split_by_project<'a>(
    sessions: &'a [crate::session_inventory::MachineSessionObservation],
    root: &Path,
) -> (
    Vec<&'a crate::session_inventory::MachineSessionObservation>,
    Vec<&'a crate::session_inventory::MachineSessionObservation>,
) {
    let repo_hash = gwt_core::repo_hash::detect_repo_identity(root)
        .map(|identity| identity.hash.as_str().to_string());
    // The sessions of one project name the same root: resolve it once.
    let mut same_root = BTreeMap::new();
    sessions.iter().partition(|row| {
        repo_hash
            .as_ref()
            .is_some_and(|hash| row.repo_hash.as_ref() == Some(hash))
            || *same_root
                .entry(row.project_root.as_path())
                .or_insert_with(|| {
                    row.project_root == root || normalized(&row.project_root) == root
                })
    })
}

/// [`AgentCapacity::workers_outside`] of the project at `project_root`, by what
/// runs now.
pub(crate) fn workers_outside(
    sessions: &[crate::session_inventory::MachineSessionObservation],
    project_root: &Path,
) -> usize {
    let (own, other) = split_by_project(sessions, &normalized(project_root));
    (other.into_iter())
        .chain(own.into_iter().filter(|row| !row.monitor_owned))
        .filter(|row| row.role != MachineSessionRole::Pm)
        .count()
}

fn project_capacity_at(
    snapshot: &MachineCapacitySnapshot,
    project_root: &Path,
    monitored: &BTreeSet<String>,
    reviews: usize,
    now: u64,
) -> AgentCapacity {
    let root = normalized(project_root);
    let (own, other) = split_by_project(&snapshot.inventory.sessions, &root);
    let tracked = |row: &crate::session_inventory::MachineSessionObservation| {
        row.monitor_owned || monitored.contains(&row.session.session_id)
    };
    let count_role = |rows: &[&crate::session_inventory::MachineSessionObservation], role| {
        rows.iter().filter(|row| row.role == role).count()
    };
    let mut own_roots = BTreeSet::from([root.clone()]);
    own_roots.extend(own.iter().map(|row| normalized(&row.session.worktree_path)));
    let own_targets = own_roots
        .iter()
        .map(|root| root.join("target"))
        .collect::<BTreeSet<_>>();
    let disk_observed = own_roots.iter().any(|root| {
        snapshot.disk_observations.get(root).is_some_and(|sample| {
            fresh(
                sample.observed_at,
                sample.observed_at.saturating_add(SNAPSHOT_TTL_SECS),
                now,
            )
        })
    });
    let target = snapshot
        .targets
        .iter()
        .filter(|(path, measurement)| {
            own_targets.contains(*path)
                && fresh(measurement.observed_at, measurement.valid_until(), now)
        })
        .map(|(_, measurement)| measurement.bytes)
        .max();
    // The largest completed fresh target is conservative across the machine;
    // a requested project still needs its own measured representative, including zero.
    let target = target.map(|own| {
        snapshot
            .targets
            .values()
            .filter(|measurement| fresh(measurement.observed_at, measurement.valid_until(), now))
            .map(|measurement| measurement.bytes)
            .max()
            .unwrap_or(own)
            .max(own)
    });
    let current = fresh(snapshot.observed_at, snapshot.expires_at, now)
        && now.saturating_sub(snapshot.observed_at) < SNAPSHOT_TTL_SECS;
    let mut view = calculate(&Inputs {
        cores: snapshot.performance_cores,
        gui: snapshot.gui_cpu_millicores,
        ram: snapshot.available_ram_bytes,
        ram_per_agent: snapshot.per_agent_ram_bytes,
        disk: snapshot.free_disk_bytes.filter(|_| disk_observed),
        target,
        live: snapshot.inventory.sessions.len(),
        other: other.len(),
        pm: count_role(&own, MachineSessionRole::Pm),
        untracked: own
            .iter()
            .filter(|row| row.role != MachineSessionRole::Pm && !tracked(row))
            .count(),
        reviews: reviews.max(
            own.iter()
                .filter(|row| row.role == MachineSessionRole::Review && tracked(row))
                .count(),
        ),
        inventory_complete: current && snapshot.inventory.uncertainties.is_empty(),
    });
    view.own_implementation_agents = count_role(&own, MachineSessionRole::Implementation);
    view.own_review_agents = count_role(&own, MachineSessionRole::Review);
    view.other_pm_agents = count_role(&other, MachineSessionRole::Pm);
    view.other_implementation_agents = count_role(&other, MachineSessionRole::Implementation);
    view.other_review_agents = count_role(&other, MachineSessionRole::Review);
    view.observed_at = Some(snapshot.observed_at);
    view.expires_at = Some(snapshot.expires_at);
    view.memory_critical = current && snapshot.memory_critical;
    let mut diagnostics = Vec::new();
    if !current {
        diagnostics.push("snapshot_expired: wait for the next measurement".to_string());
    }
    if !disk_observed || snapshot.free_disk_bytes.is_none() {
        diagnostics.push(
            "project_disk_measurement_unavailable: check volume/path access or use Manual"
                .to_string(),
        );
    }
    if target.is_none() {
        diagnostics.push(
            "target measurement unavailable: wait for the scan; if missing/empty, build the project or use Manual"
                .to_string(),
        );
    }
    // Keep recovery advice and grouped inventory ahead of verbose paths.
    diagnostics.extend(
        snapshot
            .inventory
            .uncertainties
            .iter()
            .map(|uncertainty| format!("inventory_uncertain: {}", uncertainty.reason)),
    );
    if target.is_none() {
        diagnostics.push(format!("target: {}", root.join("target").display()));
    }
    diagnostics.extend(snapshot.diagnostics.iter().cloned());
    view.reason = capacity_reason_summary(view.reason, &diagnostics);
    view
}

fn capacity_reason_summary(mut reason: String, diagnostics: &[String]) -> String {
    let mut counts = BTreeMap::new();
    for diagnostic in diagnostics {
        *counts.entry(diagnostic).or_insert(0_usize) += 1;
    }
    for diagnostic in diagnostics {
        let Some(count) = counts.remove(diagnostic) else {
            continue;
        };
        reason.push_str("; ");
        reason.push_str(diagnostic);
        if count > 1 {
            reason.push_str(&format!(" ×{count}"));
        }
    }
    if reason.chars().count() > MAX_REASON_CHARS {
        reason = reason.chars().take(MAX_REASON_CHARS - 1).collect();
        reason.push('…');
    }
    reason
}

/// GUI-independent refresh. CPU baselines and target walks survive ticks;
/// only complete target measurements enter the shared atomic file.
pub fn refresh_machine_capacity(project_root: &Path) -> io::Result<()> {
    refresh_machine_capacity_for_projects(&[project_root.to_path_buf()])
}

/// One host tick shares its machine sample, target-walk budget and atomic write.
pub fn refresh_machine_capacity_for_projects(project_roots: &[PathBuf]) -> io::Result<()> {
    if project_roots.is_empty() {
        return Ok(());
    }
    static PROBE: OnceLock<Mutex<RuntimeProbe>> = OnceLock::new();
    let mut probe = PROBE
        .get_or_init(|| Mutex::new(RuntimeProbe::default()))
        .lock()
        .map_err(|_| io::Error::other("capacity probe poisoned"))?;
    probe.refresh_projects(project_roots)
}

#[derive(Default)]
struct RuntimeProbe {
    runtime_dir: PathBuf,
    system: Option<sysinfo::System>,
    last_cpu_sample: Option<Instant>,
    walks: BTreeMap<PathBuf, TargetWalk>,
    gui_identities: BTreeSet<(u32, u64)>,
    machine_sample: Option<MachineCapacitySnapshot>,
    machine_sample_completed_at: Option<Instant>,
}

impl RuntimeProbe {
    #[cfg(test)]
    fn refresh(&mut self, project_root: &Path) -> io::Result<()> {
        self.refresh_projects(&[project_root.to_path_buf()])
    }

    fn refresh_projects(&mut self, project_roots: &[PathBuf]) -> io::Result<()> {
        self.refresh_projects_with_scan(project_roots, TargetWalk::advance)
    }

    fn refresh_projects_with_scan(
        &mut self,
        project_roots: &[PathBuf],
        mut advance: impl FnMut(&mut TargetWalk, &mut usize, Instant) -> io::Result<Option<u64>>,
    ) -> io::Result<()> {
        use fs2::FileExt;
        let directory = capacity_directory();
        if self.runtime_dir != directory {
            *self = Self {
                runtime_dir: directory.clone(),
                ..Self::default()
            };
        }
        std::fs::create_dir_all(&directory)?;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("agent-capacity.lock"))?;
        // A different runtime already refreshing should not block a daemon tick.
        match lock.try_lock_exclusive() {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) => return Err(error),
        }
        let now = epoch_seconds();
        let previous = read_snapshot(&snapshot_path()).unwrap_or_default();
        let elapsed = self
            .machine_sample_completed_at
            .map(|sample| sample.elapsed())
            .unwrap_or(Duration::MAX);
        let local = self
            .machine_sample
            .as_ref()
            .filter(|sample| reusable_machine_sample(sample.observed_at, elapsed, now))
            .cloned();
        let completed_age = Duration::from_secs(now.saturating_sub(previous.sample_completed_at));
        let machine = if let Some(local) = local {
            local
        } else if previous.sample_completed_at > 0
            && previous.sample_completed_at <= now
            && fresh(previous.observed_at, previous.expires_at, now)
            && reusable_machine_sample(previous.observed_at, completed_age, now)
        {
            self.machine_sample_completed_at = Instant::now().checked_sub(completed_age);
            previous.clone()
        } else {
            self.sample_machine(&previous, now)?
        };
        self.machine_sample = Some(machine.clone());
        let inventory = machine.inventory;
        let mut roots = project_roots
            .iter()
            .map(|root| normalized(root))
            .collect::<BTreeSet<_>>();
        roots.extend(
            inventory
                .sessions
                .iter()
                .map(|row| normalized(&row.session.worktree_path)),
        );
        let mut disk_errors = Vec::new();
        let updates = roots
            .iter()
            .map(|root| {
                let available = match fs2::available_space(root) {
                    Ok(bytes) => Some(bytes),
                    Err(error) => {
                        disk_errors.push(format!(
                            "disk_measurement_unavailable: {}: {error}; excluded from disk estimate; check volume/path access",
                            root.display()
                        ));
                        None
                    }
                };
                (root.clone(), available)
            })
            .collect::<BTreeMap<_, _>>();
        let disk_observations = merge_disk_observations(previous.disk_observations, updates, now);
        let free_disk_bytes = disk_observations
            .values()
            .map(|sample| sample.available_bytes)
            .min();
        let mut diagnostics = machine.diagnostics;
        diagnostics.extend(disk_errors);
        let paths = roots
            .into_iter()
            .map(|root| root.join("target"))
            .collect::<BTreeSet<_>>();
        let mut targets = previous.targets;
        targets.retain(|_, value| {
            fresh(value.observed_at, value.valid_until(), now) && value.in_use(now)
        });
        for path in &paths {
            if let Some(value) = targets.get_mut(path) {
                value.last_requested_at = now;
            }
        }
        self.walks.retain(|_, walk| {
            walk.last_requested_at <= now
                && now.saturating_sub(walk.last_requested_at) < TARGET_TTL_SECS
        });
        let started = Instant::now();
        let own_targets = project_roots
            .iter()
            .map(|root| normalized(root).join("target"))
            .collect::<BTreeSet<_>>();
        let mut awaited_entries = SCAN_ENTRIES_PER_REFRESH;
        let mut quiet_entries = SCAN_ENTRIES_PER_REFRESH / QUIET_SCAN_PART as usize;
        for path in paths {
            if targets.get(&path).is_some_and(|sample| {
                sample.bytes > 0
                    && now < sample.observed_at.saturating_add(sample.remeasure_after())
                    // `cargo clean` must not leave the old size for an hour.
                    && path.is_dir()
            }) {
                continue;
            }
            let walk = self
                .walks
                .entry(path.clone())
                .or_insert_with(|| TargetWalk {
                    started_at: now,
                    ..TargetWalk::new(path.clone())
                });
            walk.last_requested_at = now;
            let started_at = walk.started_at;
            // Admission waits for the first measurement of a project's own target.
            let (remaining, time) = if own_targets.contains(&path) && !targets.contains_key(&path) {
                (&mut awaited_entries, SCAN_TIME_PER_REFRESH)
            } else {
                (&mut quiet_entries, SCAN_TIME_PER_REFRESH / QUIET_SCAN_PART)
            };
            let budget_before = *remaining;
            let measurement = match advance(walk, remaining, started + time) {
                // Missing build output is known zero consumption, not a failed sensor.
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(0)),
                result => result,
            };
            let advanced = *remaining < budget_before;
            if advanced {
                walk.ticks += 1;
            }
            let walk_ticks = walk.ticks;
            match measurement {
                Ok(Some(bytes)) => {
                    self.walks.remove(&path);
                    let others = targets
                        .iter()
                        .filter(|(other, _)| **other != path)
                        .map(|(_, sample)| sample.walk_ticks)
                        .sum::<u64>();
                    targets.insert(
                        path,
                        TargetMeasurement {
                            bytes,
                            observed_at: now,
                            refreshed_until: 0,
                            walk_ticks,
                            remeasure_after: target_remeasure_after(others + walk_ticks),
                            last_requested_at: now,
                        },
                    );
                }
                Ok(None) => {
                    // A refresh walk can outlast TARGET_TTL_SECS under the
                    // per-tick budget. While one that began inside the
                    // completed sample's TTL keeps advancing, keep that sample
                    // published on a short lease; a stalled, failed or
                    // post-expiry walk lets it lapse.
                    if let Some(sample) = targets
                        .get_mut(&path)
                        .filter(|sample| advanced && started_at < sample.expires_at())
                    {
                        sample.refreshed_until = now.saturating_add(SNAPSHOT_TTL_SECS);
                    }
                    diagnostics.push(format!(
                        "target_measurement_in_progress: {}; wait for the scan or use Manual",
                        path.display()
                    ))
                }
                Err(error) => {
                    self.walks.remove(&path);
                    targets.remove(&path);
                    diagnostics.push(format!(
                        "target_measurement_unavailable: {}: {error}; excluded from disk estimate; check path access or use Manual",
                        path.display()
                    ));
                }
            }
        }
        // Everything the sample measured is published, whatever it measures.
        let mut snapshot = MachineCapacitySnapshot {
            free_disk_bytes,
            disk_observations,
            targets,
            inventory,
            diagnostics,
            // Counted again below; a reused sample already holds its counts.
            projects: BTreeMap::new(),
            ..machine
        };
        let target = snapshot
            .targets
            .values()
            .map(|measurement| measurement.bytes)
            .max();
        let machine = calculate(&Inputs {
            cores: snapshot.performance_cores,
            gui: snapshot.gui_cpu_millicores,
            ram: snapshot.available_ram_bytes,
            ram_per_agent: snapshot.per_agent_ram_bytes,
            disk: snapshot.free_disk_bytes,
            target,
            live: snapshot.inventory.sessions.len(),
            inventory_complete: snapshot.inventory.uncertainties.is_empty(),
            ..Inputs::default()
        });
        snapshot.machine_budget = machine.machine_budget;
        snapshot.constraints = machine.constraints;
        for root in project_roots {
            snapshot.projects.entry(normalized(root)).or_default();
        }
        for row in &snapshot.inventory.sessions {
            let count = snapshot
                .projects
                .entry(row.project_root.clone())
                .or_default();
            count.total += 1;
            match row.role {
                MachineSessionRole::Pm => count.pm += 1,
                MachineSessionRole::Implementation => count.implementation += 1,
                MachineSessionRole::Review => count.review += 1,
            }
            if row.role != MachineSessionRole::Pm {
                if row.monitor_owned {
                    count.monitor_workers += 1;
                } else {
                    count.untracked_workers += 1;
                }
            }
        }
        let bytes = serde_json::to_vec(&snapshot).map_err(io::Error::other)?;
        // It is out of date in 30 seconds and written again in five, so nobody
        // needs it to outlast a crash of the system.
        use gwt_github::cache::{write_atomic_with_durability, Durability::RenameOnly};
        write_atomic_with_durability(&snapshot_path(), &bytes, RenameOnly)
    }

    fn sample_machine(
        &mut self,
        previous: &MachineCapacitySnapshot,
        now: u64,
    ) -> io::Result<MachineCapacitySnapshot> {
        let system = match &mut self.system {
            Some(system) => system,
            slot @ None => slot.insert(sysinfo::System::new().map_err(io::Error::other)?),
        };
        system.refresh_memory();
        let inventory = crate::session_inventory::observe_machine_sessions_with_system(
            &gwt_core::paths::gwt_sessions_dir(),
            system,
        );
        let gui_pids = system
            .processes()
            .values()
            .filter(|process| {
                is_whole_process(process)
                    && is_gui_process(process.exe().unwrap_or_else(|| Path::new(process.name())))
            })
            .map(sysinfo::Process::pid)
            .collect::<Vec<_>>();
        #[cfg(any(windows, target_os = "macos"))]
        {
            // Session liveness needs fresh identities for every process; CPU
            // counters are consumed only for GUI roots. On Windows, sampling
            // every unrelated process repeats GetSystemTimes for each one; on
            // macOS it copies each one's argument block (Issue #8121).
            system.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::Some(&gui_pids),
                true,
                sysinfo::ProcessRefreshKind::nothing().with_cpu(),
            );
        }
        let gui = gui_pids
            .iter()
            .filter_map(|pid| system.process(*pid))
            .collect::<Vec<_>>();
        let current_gui = gui
            .iter()
            .map(|process| {
                (
                    process.pid().as_u32(),
                    crate::process::snapshot_process_start_identity(
                        process.pid().as_u32(),
                        process,
                    ),
                )
            })
            .collect::<BTreeSet<_>>();
        let elapsed = self
            .last_cpu_sample
            .is_some_and(|sample| sample.elapsed() >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let sampled = cpu_baseline_ready(&self.gui_identities, &current_gui, elapsed);
        let same_gui_fresh = previous.gui_identities == current_gui
            && fresh(previous.observed_at, previous.expires_at, now);
        let cpu = if gui.is_empty() {
            Some(0)
        } else if sampled {
            let millicores = gui
                .iter()
                .map(|process| f64::from(process.cpu_usage()) * 10.0)
                .sum::<f64>();
            millicores.is_finite().then(|| {
                smoothed_gui_cpu(
                    previous.gui_cpu_millicores.filter(|_| same_gui_fresh),
                    millicores.max(0.0).ceil() as u64,
                )
            })
        } else if same_gui_fresh {
            previous.gui_cpu_millicores
        } else {
            None
        };
        self.last_cpu_sample = Some(Instant::now());
        self.gui_identities = current_gui.clone();
        let per_agent_ram_bytes = inventory
            .sessions
            .iter()
            .filter_map(|row| row.resident_memory_bytes)
            .max()
            .unwrap_or(RAM_FLOOR_BYTES)
            .max(RAM_FLOOR_BYTES);
        let mut diagnostics = Vec::new();
        if cpu.is_none() {
            diagnostics.push(
                if sampled {
                    "gui_cpu_measurement_unavailable"
                } else {
                    "gui_cpu_warming"
                }
                .to_string(),
            );
        }
        if inventory.sessions.is_empty() {
            diagnostics
                .push("per_agent_ram: 0.5 GiB lower-bound estimate (no live PTY RSS)".to_string());
        }
        self.machine_sample_completed_at = Some(Instant::now());
        Ok(MachineCapacitySnapshot {
            observed_at: now,
            expires_at: now.saturating_add(SNAPSHOT_TTL_SECS),
            sample_completed_at: epoch_seconds(),
            performance_cores: performance_cores(),
            gui_cpu_millicores: cpu,
            gui_identities: current_gui,
            available_ram_bytes: (system.total_memory() > 0).then(|| system.available_memory()),
            memory_critical: memory_is_critical(
                sysctl_u32("kern.memorystatus_vm_pressure_level"),
                system.total_memory(),
                system.available_memory(),
            ),
            per_agent_ram_bytes,
            inventory,
            diagnostics,
            ..MachineCapacitySnapshot::default()
        })
    }
}

/// Linux lists each thread like a process with the program of its own. A gwt
/// starts and ends threads all the time: counted as more of them, each new one
/// started the CPU baseline over, and no agent was admitted for minutes.
fn is_whole_process(process: &sysinfo::Process) -> bool {
    process.thread_kind().is_none()
}

fn is_gui_process(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("gwt"))
}

/// Share of a GUI CPU rise applied per machine refresh (Issue #7922).
const GUI_CPU_RISE_DIVISOR: u64 = 6;

/// Issue #7922: the CPU budget is P cores minus GUI CPU, so a momentary GUI
/// spike used to swing admission between 4 and 0 within minutes. A rise is
/// absorbed over several refreshes (sustained load still converges in about
/// two minutes); a fall applies at once so relief is never delayed.
fn smoothed_gui_cpu(previous: Option<u64>, sample: u64) -> u64 {
    match previous {
        Some(previous) if sample > previous => {
            previous + (sample - previous).div_ceil(GUI_CPU_RISE_DIVISOR)
        }
        _ => sample,
    }
}

fn cpu_baseline_ready(
    previous: &BTreeSet<(u32, u64)>,
    current: &BTreeSet<(u32, u64)>,
    elapsed: bool,
) -> bool {
    elapsed && current.iter().all(|(_, started)| *started > 0) && current.is_subset(previous)
}

fn performance_cores() -> Option<usize> {
    select_core_budget(
        sysctl_cores,
        std::thread::available_parallelism().ok().map(usize::from),
    )
}

fn select_core_budget(
    mut probe: impl FnMut(&str) -> Option<usize>,
    logical: Option<usize>,
) -> Option<usize> {
    probe("hw.perflevel0.logicalcpu")
        .filter(|value| *value > 0)
        .or_else(|| probe("hw.ncpu").filter(|value| *value > 0))
        .or(logical.filter(|value| *value > 0))
}

fn sysctl_cores(key: &str) -> Option<usize> {
    sysctl_u32(key).map(|value| value as usize)
}

fn sysctl_u32(key: &str) -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let key = std::ffi::CString::new(key).ok()?;
        let mut value = 0_u32;
        let mut length = std::mem::size_of_val(&value);
        // SAFETY: NUL-terminated key and a correctly sized writable u32.
        let result = unsafe {
            libc::sysctlbyname(
                key.as_ptr(),
                (&mut value as *mut u32).cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        (result == 0 && length == std::mem::size_of_val(&value) && value > 0).then_some(value)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = key;
        None
    }
}

struct TargetWalk {
    root: PathBuf,
    pending: Vec<PathBuf>,
    current: Option<std::fs::ReadDir>,
    bytes: u64,
    last_requested_at: u64,
    started_at: u64,
    ticks: u64,
}

impl TargetWalk {
    fn new(path: PathBuf) -> Self {
        Self {
            root: path.clone(),
            pending: vec![path],
            current: None,
            bytes: 0,
            last_requested_at: 0,
            started_at: 0,
            ticks: 0,
        }
    }

    fn advance(&mut self, remaining: &mut usize, deadline: Instant) -> io::Result<Option<u64>> {
        self.advance_with(remaining, || Instant::now() >= deadline)
    }

    fn advance_with(
        &mut self,
        remaining: &mut usize,
        mut should_yield: impl FnMut() -> bool,
    ) -> io::Result<Option<u64>> {
        loop {
            if *remaining == 0 || should_yield() {
                return Ok(None);
            }
            if self.current.is_none() {
                let Some(path) = self.pending.pop() else {
                    // An open directory iterator can outlive a removed target.
                    // Never publish its accumulated bytes as a current sample.
                    if !std::fs::metadata(&self.root)?.is_dir() {
                        return Err(io::Error::from(io::ErrorKind::NotADirectory));
                    }
                    return Ok(Some(self.bytes));
                };
                *remaining -= 1;
                self.current = match std::fs::read_dir(&path) {
                    Ok(entries) => Some(entries),
                    Err(error) if error.kind() == io::ErrorKind::NotFound && path != self.root => {
                        continue;
                    }
                    Err(error) => return Err(error),
                };
            }
            let Some(entry) = self.current.as_mut().unwrap().next() else {
                self.current = None;
                continue;
            };
            *remaining = remaining.saturating_sub(1);
            // Cargo may remove intermediate artifacts between bounded ticks.
            // Disappeared children contribute zero; other I/O errors invalidate
            // the walk rather than turning a partial scan into a measurement.
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if kind.is_dir() {
                self.pending.push(entry.path());
            } else if kind.is_file() {
                match entry.metadata() {
                    Ok(metadata) => self.bytes = self.bytes.saturating_add(metadata.len()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured() -> Inputs {
        Inputs {
            cores: Some(8),
            gui: Some(0),
            ram: Some(80),
            ram_per_agent: 4,
            disk: Some(100),
            target: Some(5),
            inventory_complete: true,
            ..Inputs::default()
        }
    }

    #[test]
    fn memory_is_critical_by_the_system_signal_or_the_last_reserve() {
        const GIB: u64 = 1 << 30;
        assert!(memory_is_critical(Some(4), 16 * GIB, 8 * GIB));
        assert!(!memory_is_critical(Some(2), 16 * GIB, 1));
        assert!(memory_is_critical(None, 16 * GIB, GIB / 2 - 1));
        assert!(!memory_is_critical(None, 16 * GIB, GIB / 2));
        assert!(!memory_is_critical(None, 128 * GIB, GIB), "at most 1 GiB");
        assert!(!memory_is_critical(None, 0, 0), "not measured");
    }

    #[test]
    fn recommends_pcores_minus_one_with_one_resident_pm_and_review_consumption() {
        let absent = calculate(&measured());
        assert_eq!(absent.machine_budget, Some(8));
        assert_eq!(absent.recommended_worker_limit, 7);
        let resident = calculate(&Inputs {
            live: 3,
            pm: 1,
            reviews: 1,
            ..measured()
        });
        assert_eq!(
            resident.recommended_worker_limit, 7,
            "existing PM is deducted once"
        );
        assert_eq!(resident.recommended_implementation_count, 6);
    }

    #[test]
    fn normalizes_free_resources_to_machine_total_before_other_project_deductions() {
        let view = calculate(&Inputs {
            live: 5,
            other: 3,
            pm: 1,
            ram: Some(8),
            ..measured()
        });
        assert_eq!(view.machine_budget, Some(7));
        assert_eq!(view.recommended_worker_limit, 3);
        assert_eq!(view.limiting_constraint, "ram");
        assert!(view.reason.contains("other=3"));
    }

    #[test]
    fn measured_gui_cpu_disk_and_untracked_panes_reduce_recommendation() {
        let view = calculate(&Inputs {
            gui: Some(1_250),
            live: 2,
            untracked: 2,
            ..measured()
        });
        assert_eq!(view.machine_budget, Some(6));
        assert_eq!(view.recommended_worker_limit, 3);
        assert_eq!(view.limiting_constraint, "cpu");
        let disk = calculate(&Inputs {
            disk: Some(10),
            ..measured()
        });
        assert_eq!(disk.machine_budget, Some(2));
        assert_eq!(disk.recommended_worker_limit, 1);
        assert_eq!(disk.limiting_constraint, "disk");
    }

    #[test]
    fn zero_and_missing_measurements_fail_closed_without_clamping_to_one() {
        let zero = calculate(&Inputs {
            gui: Some(8_000),
            ..measured()
        });
        assert_eq!(zero.machine_budget, Some(0));
        assert!(zero.measurement_complete);
        assert_eq!(zero.recommended_worker_limit, 0);
        let empty_target = calculate(&Inputs {
            target: Some(0),
            ..measured()
        });
        assert!(empty_target.measurement_complete);
        assert_eq!(empty_target.machine_budget, Some(8));
        for missing in [
            Inputs {
                target: None,
                ..measured()
            },
            Inputs {
                gui: None,
                ..measured()
            },
            Inputs {
                inventory_complete: false,
                ..measured()
            },
        ] {
            let view = calculate(&missing);
            assert!(!view.measurement_complete);
            assert_eq!(view.machine_budget, None);
            assert_eq!(view.recommended_worker_limit, 0);
            assert!(!view.reason.is_empty());
        }
    }

    /// work-slots FR-005: what is measured still limits when a part is not.
    #[test]
    fn a_missing_measurement_leaves_the_others_as_the_limit() {
        let limit = |input: Inputs| {
            let now = epoch_seconds();
            AgentCapacity {
                observed_at: Some(now),
                expires_at: Some(now + 30),
                ..calculate(&input)
            }
            .measured_worker_limit()
        };
        let complete = limit(Inputs {
            cores: Some(5),
            ..measured()
        });
        assert_eq!(
            limit(Inputs {
                cores: Some(5),
                inventory_complete: false,
                ..measured()
            }),
            complete
        );
        assert!(complete.is_some_and(|workers| workers < 5));
        assert_eq!(limit(Inputs::default()), None);
        assert_eq!(calculate(&Inputs::default()).measured_worker_limit(), None);
    }

    #[test]
    fn all_equal_machine_constraints_remain_visible_as_binding() {
        let view = calculate(&Inputs {
            cores: Some(2),
            ram: Some(8),
            disk: Some(10),
            ..measured()
        });
        assert_eq!(view.constraints.iter().filter(|row| row.binding).count(), 3);
        assert_eq!(view.limiting_constraint, "cpu,ram,disk");
    }

    fn scan_target(path: &Path, entry_budget: usize) -> Option<u64> {
        let mut walk = TargetWalk::new(path.to_path_buf());
        for _ in 0..100 {
            let mut budget = entry_budget;
            if let Some(bytes) = walk.advance_with(&mut budget, || false).unwrap() {
                return Some(bytes);
            }
        }
        None
    }

    fn refresh_target_measurement(
        root: &Path,
        mut refresh: impl FnMut() -> io::Result<()>,
    ) -> MachineCapacitySnapshot {
        let pending = format!(
            "target_measurement_in_progress: {}; wait for the scan or use Manual",
            root.join("target").display()
        );
        for _ in 0..100 {
            refresh().unwrap();
            let snapshot = read_snapshot(&snapshot_path()).unwrap();
            if !snapshot.diagnostics.contains(&pending) {
                return snapshot;
            }
        }
        panic!("target measurement remained in progress after 100 refreshes: {pending}");
    }

    #[test]
    fn target_measurement_resumes_small_budgets_and_ignores_symlinked_children() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..20 {
            let directory = temp.path().join(index.to_string());
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("artifact"), [0_u8; 8]).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(temp.path(), temp.path().join("cycle")).unwrap();
        assert_eq!(scan_target(temp.path(), 2), Some(160));
    }

    #[test]
    fn target_measurement_skips_a_child_removed_between_refreshes() {
        let temp = tempfile::tempdir().unwrap();
        let removed = temp.path().join("removed");
        std::fs::create_dir(&removed).unwrap();
        std::fs::write(removed.join("artifact"), [0_u8; 9]).unwrap();
        std::fs::write(temp.path().join("survivor"), [0_u8; 7]).unwrap();
        let mut walk = TargetWalk::new(temp.path().to_path_buf());
        while !walk.pending.contains(&removed) {
            assert_eq!(walk.advance_with(&mut 1, || false).unwrap(), None);
        }
        std::fs::remove_dir_all(&removed).unwrap();
        assert_eq!(walk.advance_with(&mut 100, || false).unwrap(), Some(7));
    }

    #[test]
    fn target_measurement_rejects_root_removed_before_completion() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("target");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("artifact"), [0_u8; 9]).unwrap();
        let mut walk = TargetWalk::new(root.clone());
        assert_eq!(walk.advance_with(&mut 2, || false).unwrap(), None);
        assert_eq!(walk.bytes, 9);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            walk.advance_with(&mut 100, || false).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn absent_shared_snapshot_is_diagnostic_and_never_creates_runtime_files() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let view = project_capacity(temp.path(), &BTreeSet::new(), 0);
        assert_eq!(view.recommended_worker_limit, 0);
        assert!(view.reason.contains("snapshot_unavailable"));
        assert!(!gwt_core::paths::gwt_runtime_dir().exists());
    }

    fn snapshot(root: &Path) -> MachineCapacitySnapshot {
        MachineCapacitySnapshot {
            observed_at: 100,
            expires_at: 130,
            performance_cores: Some(8),
            gui_cpu_millicores: Some(0),
            available_ram_bytes: Some(80),
            per_agent_ram_bytes: 4,
            free_disk_bytes: Some(100),
            disk_observations: BTreeMap::from([(
                normalized(root),
                DiskMeasurement {
                    available_bytes: 100,
                    observed_at: 100,
                },
            )]),
            targets: BTreeMap::from([(
                normalized(root).join("target"),
                TargetMeasurement {
                    bytes: 5,
                    observed_at: 100,
                    refreshed_until: 0,
                    walk_ticks: 0,
                    remeasure_after: 0,
                    last_requested_at: 0,
                },
            )]),
            ..MachineCapacitySnapshot::default()
        }
    }

    #[test]
    fn snapshot_and_target_deadlines_are_revalidated_on_each_read() {
        let temp = tempfile::tempdir().unwrap();
        let snapshot = snapshot(temp.path());
        let fresh = project_capacity_at(&snapshot, temp.path(), &BTreeSet::new(), 0, 101);
        assert!(fresh.measurement_complete);
        assert_eq!(fresh.recommended_worker_limit, 7);
        let stale = project_capacity_at(&snapshot, temp.path(), &BTreeSet::new(), 0, 130);
        assert!(!stale.measurement_complete);
        assert_eq!(stale.recommended_worker_limit, 0);
        assert!(stale.reason.contains("snapshot_expired"));
        let mut snapshot = snapshot;
        snapshot.observed_at = 800;
        snapshot.expires_at = 830;
        let target_stale = project_capacity_at(&snapshot, temp.path(), &BTreeSet::new(), 0, 801);
        assert!(!target_stale.measurement_complete);
        assert_eq!(target_stale.recommended_worker_limit, 0);
        let retained_view = AgentCapacity {
            measurement_complete: true,
            observed_at: Some(1),
            expires_at: Some(2),
            ..AgentCapacity::default()
        };
        assert!(!retained_view.is_fresh());
    }

    fn row(
        root: &Path,
        id: &str,
        role: MachineSessionRole,
        monitored: bool,
    ) -> crate::session_inventory::MachineSessionObservation {
        crate::session_inventory::MachineSessionObservation {
            project_root: root.to_path_buf(),
            repo_hash: None,
            role,
            monitor_owned: monitored,
            resident_memory_bytes: Some(1),
            session: crate::session_inventory::SessionObservation {
                session_id: id.to_string(),
                issue_number: None,
                execution_binding_missing: false,
                agent_id: "codex".to_string(),
                worktree_path: root.to_path_buf(),
                worktree_exists: true,
                host_pid: 1,
                child_pid: 2,
                child_started_at: 3,
                started_at: "epoch".to_string(),
                launch_origin: gwt_agent::SessionLaunchOrigin::Unknown,
                launch_entrypoint: None,
                restore_source_session_id: None,
            },
        }
    }

    #[test]
    fn canonical_monitor_provenance_and_observed_reviews_work_without_ui_binding_ids() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("own");
        let foreign = temp.path().join("other");
        let mut snapshot = snapshot(&own);
        snapshot.inventory.sessions = vec![
            row(&own, "pm", MachineSessionRole::Pm, false),
            row(&own, "review", MachineSessionRole::Review, true),
            row(&own, "manual", MachineSessionRole::Implementation, false),
            row(&foreign, "foreign-pm", MachineSessionRole::Pm, false),
            row(
                &foreign,
                "foreign-worker",
                MachineSessionRole::Implementation,
                true,
            ),
            row(&foreign, "foreign-review", MachineSessionRole::Review, true),
        ];
        let view = project_capacity_at(&snapshot, &own, &BTreeSet::new(), 0, 101);
        assert_eq!(view.machine_live_agents, 6);
        assert_eq!(view.other_live_agents, 3);
        assert_eq!(view.own_pm_agents, 1);
        assert_eq!(view.own_review_agents, 1);
        assert_eq!(view.other_pm_agents, 1);
        assert_eq!(view.other_implementation_agents, 1);
        assert_eq!(view.other_review_agents, 1);
        assert_eq!(view.recommended_total_count, 5);
        assert_eq!(view.recommended_worker_limit, 3);
        assert_eq!(view.recommended_implementation_count, 2);
        let tracked_manual = project_capacity_at(
            &snapshot,
            &own,
            &BTreeSet::from(["manual".to_string()]),
            0,
            101,
        );
        assert_eq!(tracked_manual.recommended_worker_limit, 4);
    }

    #[test]
    fn other_project_live_panes_reduce_capacity_and_release_restores_it() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("own");
        let other = temp.path().join("other");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let own = normalized(&own);
        let other = normalized(&other);
        let mut snapshot = snapshot(&own);
        snapshot.inventory.sessions = vec![
            row(&own, "own-pm", MachineSessionRole::Pm, false),
            row(&own, "own-worker", MachineSessionRole::Implementation, true),
        ];
        // Free resources cover additional panes. Keep their normalized
        // machine totals at 20 while three other panes consume and release them.
        let free_ram = 80 - 2 * snapshot.per_agent_ram_bytes;
        let free_disk = 100 - 2 * 5;
        snapshot.available_ram_bytes = Some(free_ram);
        snapshot.free_disk_bytes = Some(free_disk);
        snapshot
            .disk_observations
            .get_mut(&own)
            .unwrap()
            .available_bytes = free_disk;
        let baseline = project_capacity_at(&snapshot, &own, &BTreeSet::new(), 0, 101);
        assert!(baseline.measurement_complete);
        assert_eq!(baseline.machine_live_agents, 2);
        assert_eq!(baseline.other_live_agents, 0);
        assert_eq!(baseline.recommended_worker_limit, 7);

        snapshot.inventory.sessions.extend([
            row(&other, "other-pm", MachineSessionRole::Pm, false),
            row(
                &other,
                "other-worker",
                MachineSessionRole::Implementation,
                true,
            ),
            row(&other, "other-review", MachineSessionRole::Review, true),
        ]);
        snapshot.available_ram_bytes = Some(free_ram - 3 * snapshot.per_agent_ram_bytes);
        snapshot.free_disk_bytes = Some(free_disk - 3 * 5);
        snapshot
            .disk_observations
            .get_mut(&own)
            .unwrap()
            .available_bytes = free_disk - 3 * 5;
        let occupied = project_capacity_at(&snapshot, &own, &BTreeSet::new(), 0, 101);
        assert_eq!(occupied.machine_live_agents, 5);
        assert_eq!(occupied.other_live_agents, 3);
        assert_eq!(occupied.own_live_agents, baseline.own_live_agents);
        assert_eq!(occupied.machine_budget, baseline.machine_budget);
        assert_eq!(occupied.recommended_worker_limit, 4);
        assert!(occupied.recommended_worker_limit < baseline.recommended_worker_limit);
        for view in [&baseline, &occupied] {
            assert_eq!(
                view.constraints
                    .iter()
                    .map(|row| row.capacity)
                    .collect::<Vec<_>>(),
                vec![Some(8), Some(20), Some(20)],
                "physical resource budgets must not change with pane occupancy"
            );
        }

        snapshot
            .inventory
            .sessions
            .retain(|row| row.project_root == own);
        snapshot.available_ram_bytes = Some(free_ram);
        snapshot.free_disk_bytes = Some(free_disk);
        snapshot
            .disk_observations
            .get_mut(&own)
            .unwrap()
            .available_bytes = free_disk;
        let released = project_capacity_at(&snapshot, &own, &BTreeSet::new(), 0, 101);
        assert_eq!(released.other_live_agents, 0);
        assert_eq!(
            released, baseline,
            "ending other panes restores the original recommendation"
        );
    }

    #[test]
    fn twenty_thousand_registered_projects_do_not_consume_machine_capacity() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let own = temp.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        std::fs::create_dir_all(sessions.join("runtime")).unwrap();
        let mut snapshot = snapshot(&own);
        snapshot.inventory = crate::session_inventory::observe_machine_sessions(&sessions);
        assert_eq!(snapshot.inventory, MachineSessionInventory::default());
        let baseline = project_capacity_at(&snapshot, &own, &BTreeSet::new(), 0, 101);
        assert!(baseline.measurement_complete);
        assert_eq!(baseline.machine_budget, Some(8));
        assert_eq!(baseline.recommended_worker_limit, 7);

        let projects = gwt_core::paths::gwt_projects_dir();
        std::fs::create_dir_all(&projects).unwrap();
        for index in 0..20_000 {
            std::fs::create_dir(projects.join(format!("{index:016x}"))).unwrap();
        }
        assert_eq!(std::fs::read_dir(&projects).unwrap().count(), 20_000);
        let registered = crate::session_inventory::observe_machine_sessions(&sessions);
        assert_eq!(
            registered, snapshot.inventory,
            "registration alone creates no live PTY consumption"
        );
        snapshot.inventory = registered;
        let after_registration = project_capacity_at(&snapshot, &own, &BTreeSet::new(), 0, 101);
        assert_eq!(
            after_registration, baseline,
            "registered projects leave the shared budget and consumption unchanged"
        );
    }

    #[test]
    fn repeated_capacity_diagnostics_are_grouped_and_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("long-project-name-".repeat(5));
        std::fs::create_dir(&root).unwrap();
        let mut snapshot = snapshot(&root);
        snapshot.inventory.uncertainties = (0..37)
            .map(
                |index| crate::session_inventory::SessionObservationUncertainty {
                    runtime_path: root.join(format!("runtime/{index}/session.json")),
                    session_id: Some(format!("session-{index}")),
                    reason: "child_identity_missing".to_string(),
                },
            )
            .collect();
        // Exercise the shared snapshot boundary, not only an in-memory list
        // with identical empty identities (#5284 / #5227 recurrence).
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        let mut snapshot: MachineCapacitySnapshot = serde_json::from_slice(&bytes).unwrap();
        let view = project_capacity_at(&snapshot, &root, &BTreeSet::new(), 0, 101);
        assert!(view
            .reason
            .contains("inventory_uncertain: child_identity_missing ×37"));
        assert_eq!(view.reason.matches("child_identity_missing").count(), 1);
        let wire = serde_json::to_value(&view).unwrap();
        let reason = wire["reason"].as_str().unwrap();
        assert_eq!(reason.matches("inventory_uncertain:").count(), 1);
        assert!(reason.contains("child_identity_missing ×37"));
        snapshot.diagnostics = (0..40)
            .map(|index| format!("cause-{index}: {}", "測".repeat(80)))
            .collect();
        snapshot.free_disk_bytes = None;
        snapshot.targets.clear();
        let view = project_capacity_at(&snapshot, &root, &BTreeSet::new(), 0, 101);
        assert!(view.reason.chars().count() <= 512);
        assert!(view.reason.ends_with('…'));
        assert!(view.reason.contains("child_identity_missing ×37"));
        assert!(view.reason.contains("build the project or use Manual"));
    }

    #[test]
    fn unavailable_disk_slots_explain_pending_or_missing_target_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let mut snapshot = snapshot(temp.path());
        snapshot.targets.clear();
        snapshot.diagnostics = vec!["target_measurement_in_progress".to_string()];
        let pending = project_capacity_at(&snapshot, temp.path(), &BTreeSet::new(), 0, 101);
        assert!(!pending.measurement_complete);
        assert!(pending.reason.contains("wait"), "{}", pending.reason);
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                max_active_agents: 7,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.set_agent_capacity(pending);
        assert_eq!(monitor.effective_max_active_agents(), 7);
        snapshot.diagnostics.clear();
        let missing = project_capacity_at(&snapshot, temp.path(), &BTreeSet::new(), 0, 101);
        assert!(missing.reason.contains("build"), "{}", missing.reason);
        assert!(missing.reason.contains("Manual"), "{}", missing.reason);
        // Windows temp paths may use an 8.3 alias; recovery text uses the normalized root.
        assert!(
            missing
                .reason
                .contains(&normalized(temp.path()).join("target").display().to_string()),
            "{}",
            missing.reason
        );
        monitor.set_agent_capacity(missing);
        assert_eq!(monitor.effective_max_active_agents(), 7);
    }

    #[test]
    fn agent_capacity_reductions_report_the_limiting_resource_once() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        use gwt_core::daemon::{DaemonEndpoint, RuntimeScope, RuntimeTarget};
        let scope = RuntimeScope::from_project_root(temp.path(), RuntimeTarget::Host).unwrap();
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            "unavailable-capacity-test-transport".into(),
            "fixture-only".into(),
            env!("CARGO_PKG_VERSION").into(),
        );
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        std::fs::create_dir_all(endpoint_path.parent().unwrap()).unwrap();
        std::fs::write(&endpoint_path, serde_json::to_vec(&endpoint).unwrap()).unwrap();
        let mut sample = snapshot(temp.path());
        let now = epoch_seconds();
        sample.observed_at = now;
        sample.expires_at = now + SNAPSHOT_TTL_SECS;
        for measurement in sample.targets.values_mut() {
            measurement.observed_at = now;
        }
        for measurement in sample.disk_observations.values_mut() {
            measurement.observed_at = now;
        }
        std::fs::create_dir_all(capacity_directory()).unwrap();
        std::fs::write(snapshot_path(), serde_json::to_vec(&sample).unwrap()).unwrap();
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                max_active_agents: 9,
                ..crate::SchedulerPrefs::default()
            },
        );
        // The daemon refreshes on a Tokio worker; diagnostics must not panic or
        // close its authoritative control lane even when publication fails.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { monitor.refresh_agent_capacity(temp.path()) });
        crate::error_report::flush_backend_errors();
        assert_eq!(monitor.agent_status().max_active, 7);
        assert_eq!(
            monitor.agent_status().agent_capacity.limiting_constraint,
            "cpu"
        );
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        let row = rows
            .iter()
            .find(|row| row.message.contains("Auto capacity reduced"))
            .expect("capacity reduction must be reported");
        assert_eq!(row.context["previous_limit"], "9");
        assert_eq!(row.context["effective_limit"], "7");
        assert_eq!(row.context["limiting_constraint"], "cpu");
        assert!(row.message.contains("P cores 8"));
        assert!(row.message.contains("pm_reserve=1"));
        assert_eq!(row.target.project_root.as_deref(), temp.path().to_str());
        monitor.refresh_agent_capacity(temp.path());
        assert_eq!(
            gwt_core::error_ledger::list_since(None)
                .unwrap()
                .iter()
                .filter(|row| row.message.contains("Auto capacity reduced"))
                .count(),
            1
        );
    }

    #[test]
    fn uncertain_machine_inventory_never_becomes_available_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let mut snapshot = snapshot(temp.path());
        snapshot.inventory.uncertainties.push(
            crate::session_inventory::SessionObservationUncertainty {
                runtime_path: PathBuf::new(),
                session_id: None,
                reason: "foreign_child_unknown".to_string(),
            },
        );
        let view = project_capacity_at(&snapshot, temp.path(), &BTreeSet::new(), 0, 101);
        assert_eq!(view.recommended_worker_limit, 0);
        assert!(!view.measurement_complete);
        assert!(view.reason.contains("foreign_child_unknown"));
    }

    #[test]
    fn shared_refresh_measures_target_and_writes_an_expiring_snapshot_without_ui_clients() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("target/artifact"), [0_u8; 8]).unwrap();
        let root = normalized(&root);
        let snapshot = refresh_target_measurement(&root, || refresh_machine_capacity(&root));
        assert_eq!(snapshot.targets[&root.join("target")].bytes, 8);
        assert_eq!(snapshot.per_agent_ram_bytes, RAM_FLOOR_BYTES);
        assert!(snapshot.inventory.sessions.is_empty());
        assert_eq!(
            snapshot.expires_at - snapshot.observed_at,
            SNAPSHOT_TTL_SECS
        );
        assert!(snapshot.available_ram_bytes.is_some());
        assert!(snapshot.free_disk_bytes.is_some());
        assert!(snapshot.performance_cores.is_some());
        let wire: serde_json::Value =
            serde_json::from_slice(&std::fs::read(snapshot_path()).unwrap()).unwrap();
        assert!(
            wire.get("machine_budget").is_some(),
            "shared file carries the derived physical budget"
        );
        assert!(wire.get("constraints").is_some());
        assert!(
            wire.get("projects").is_some(),
            "shared file carries explicit live project consumption"
        );
    }

    #[test]
    fn cpu_sensor_selects_only_gui_roots() {
        assert!(is_gui_process(Path::new(
            "/Applications/GWT.app/Contents/MacOS/gwt"
        )));
        for name in ["gwtd", "gwt-helper", "codex", "cargo"] {
            assert!(!is_gui_process(Path::new(name)));
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_threads_of_a_gwt_are_not_more_of_them() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || ended.recv());
        let mut probe = RuntimeProbe::default();
        probe
            .sample_machine(&MachineCapacitySnapshot::default(), epoch_seconds())
            .unwrap();
        drop(end);
        let _ = thread.join();
        let own = sysinfo::Pid::from_u32(std::process::id());
        let system = probe.system.as_ref().unwrap();
        let program = system.process(own).unwrap().exe().unwrap();
        let listed = system
            .processes()
            .values()
            .filter(|row| row.exe() == Some(program))
            .filter(|row| row.pid() == own || row.parent() == Some(own))
            .collect::<Vec<_>>();
        assert!(listed.len() > 1, "the census lists the threads too");
        let whole = listed
            .iter()
            .filter(|row| is_whole_process(row))
            .map(|row| row.pid())
            .collect::<Vec<_>>();
        assert_eq!(whole, [own]);
    }

    /// Issue #8121: between samples only the processes that started, were
    /// replaced or exited are read again; the table still follows them.
    #[test]
    #[cfg(unix)]
    fn machine_sampling_follows_processes_that_start_and_exit() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let mut probe = RuntimeProbe::default();
        let sample = |probe: &mut RuntimeProbe| {
            probe
                .sample_machine(&MachineCapacitySnapshot::default(), epoch_seconds())
                .unwrap();
        };
        sample(&mut probe);
        let mut child = gwt_core::process::hidden_command("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = sysinfo::Pid::from_u32(child.id());
        sample(&mut probe);
        let listed = probe.system.as_ref().unwrap().process(pid);
        assert_eq!(
            listed.map(|process| process.name().to_os_string()),
            Some("sleep".into()),
            "a process started between samples is listed with its name"
        );
        child.kill().unwrap();
        child.wait().unwrap();
        sample(&mut probe);
        assert!(
            probe.system.as_ref().unwrap().process(pid).is_none(),
            "a process that exited between samples is dropped"
        );
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn machine_sampling_does_not_initialize_non_gui_cpu_counters() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let mut probe = RuntimeProbe::default();
        probe
            .sample_machine(&MachineCapacitySnapshot::default(), epoch_seconds())
            .unwrap();
        let current = probe
            .system
            .as_ref()
            .unwrap()
            .process(sysinfo::Pid::from_u32(std::process::id()))
            .expect("fresh census includes the test process");
        assert!(!is_gui_process(current.exe().unwrap()));
        assert_eq!(
            current.accumulated_cpu_time(),
            0,
            "capacity consumes GUI CPU only; other processes need identity, not CPU sampling"
        );
    }

    #[test]
    fn alternating_open_projects_keep_unfinished_target_walks() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        std::fs::create_dir_all(first.join("target")).unwrap();
        std::fs::create_dir_all(second.join("target")).unwrap();
        let first = normalized(&first);
        let second = normalized(&second);
        for index in 0..SCAN_ENTRIES_PER_REFRESH + 10 {
            std::fs::write(first.join("target").join(index.to_string()), [0_u8; 1]).unwrap();
        }
        std::fs::write(second.join("target/artifact"), [0_u8; 1]).unwrap();
        let mut probe = RuntimeProbe::default();
        probe.refresh(&first).unwrap();
        assert!(probe.walks.contains_key(&first.join("target")));
        probe.refresh(&second).unwrap();
        let snapshot = read_snapshot(&snapshot_path()).unwrap();
        assert!(
            probe.walks.contains_key(&first.join("target"))
                || snapshot.targets.contains_key(&first.join("target")),
            "switching requested projects must resume or complete the existing walk"
        );
    }

    #[test]
    fn performance_core_probe_uses_apple_primary_then_intel_logical_fallback() {
        let hardware = BTreeMap::from([
            ("hw.perflevel0.logicalcpu", 8),
            ("hw.ncpu", 12),
            ("hw.physicalcpu", 6),
        ]);
        assert_eq!(
            select_core_budget(|key| hardware.get(key).copied(), Some(24)),
            Some(8)
        );
        let intel = BTreeMap::from([("hw.ncpu", 12), ("hw.physicalcpu", 6)]);
        assert_eq!(
            select_core_budget(|key| intel.get(key).copied(), Some(24)),
            Some(12)
        );
        assert_eq!(select_core_budget(|_| None, Some(24)), Some(24));
        assert_eq!(select_core_budget(|_| Some(0), None), None);
    }

    #[test]
    fn newly_detected_gui_process_requires_its_own_second_cpu_sample() {
        let prior = BTreeSet::from([(1, 10)]);
        assert!(cpu_baseline_ready(&prior, &prior, true));
        assert!(!cpu_baseline_ready(
            &prior,
            &BTreeSet::from([(1, 10), (2, 20)]),
            true
        ));
        assert!(!cpu_baseline_ready(
            &prior,
            &BTreeSet::from([(1, 11)]),
            true
        ));
        assert!(!cpu_baseline_ready(&prior, &prior, false));
        assert!(!cpu_baseline_ready(&BTreeSet::new(), &prior, true));
    }

    /// Issue #7922: one heavy GUI sample (5.26 cores on 6 P cores) used to
    /// drop the CPU budget straight to 0 and back within minutes.
    #[test]
    fn gui_cpu_spike_is_damped_but_relief_applies_at_once() {
        let budget = |gui| {
            calculate(&Inputs {
                cores: Some(6),
                gui: Some(gui),
                ..Inputs::default()
            })
            .constraints[0]
                .capacity
        };
        let spiked = smoothed_gui_cpu(Some(1_000), 5_260);
        assert!(spiked < 2_000, "a single spike must be damped: {spiked}");
        assert!(budget(spiked) >= Some(4));
        let mut sustained = Some(1_000);
        for _ in 0..30 {
            sustained = Some(smoothed_gui_cpu(sustained, 5_260));
        }
        assert!(
            sustained.unwrap() >= 5_000,
            "sustained load still converges"
        );
        assert_eq!(smoothed_gui_cpu(Some(5_000), 800), 800);
        assert_eq!(smoothed_gui_cpu(None, 5_260), 5_260);
    }

    #[test]
    fn fresh_disk_observations_from_other_writers_are_preserved_and_expire() {
        let first = PathBuf::from("first");
        let second = PathBuf::from("second");
        let previous = BTreeMap::from([(
            first.clone(),
            DiskMeasurement {
                available_bytes: 2,
                observed_at: 100,
            },
        )]);
        let merged = merge_disk_observations(
            previous.clone(),
            BTreeMap::from([(second.clone(), Some(100))]),
            101,
        );
        assert_eq!(
            merged.values().map(|sample| sample.available_bytes).min(),
            Some(2)
        );
        assert_eq!(
            merged[&first].observed_at, 100,
            "merging must not freshen another sensor's timestamp"
        );
        let expired =
            merge_disk_observations(previous.clone(), BTreeMap::from([(second, Some(100))]), 130);
        assert!(!expired.contains_key(&first));
        let failed =
            merge_disk_observations(previous, BTreeMap::from([(first.clone(), None)]), 101);
        assert!(
            !failed.contains_key(&first),
            "failed required probe must not reuse the preceding value"
        );
    }

    #[test]
    fn same_tick_machine_sample_reuse_keeps_actual_sensor_deadline() {
        assert!(reusable_machine_sample(100, Duration::from_secs(4), 104));
        assert!(
            reusable_machine_sample(100, Duration::ZERO, 106),
            "a just-completed slow census is reused without resetting its original observed_at"
        );
        assert!(
            reusable_machine_sample(100, Duration::from_secs(5), 105),
            "the next five-second tick must reuse the machine observation"
        );
        assert!(!reusable_machine_sample(100, Duration::from_secs(10), 110));
        assert!(!reusable_machine_sample(105, Duration::from_secs(1), 104));
        assert!(
            !reusable_machine_sample(100, Duration::ZERO, 130),
            "completed census must not extend its original sensor TTL"
        );
    }

    #[test]
    fn capacity_storage_is_shared_by_projects_within_one_home() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        for root in [&first, &second] {
            std::fs::create_dir_all(root.join("target")).unwrap();
            std::fs::write(root.join("target/artifact"), [0_u8; 1]).unwrap();
        }
        let mut probe = RuntimeProbe::default();
        let roots = [normalized(&first), normalized(&second)];
        for root in &roots {
            refresh_target_measurement(root, || probe.refresh_projects(&roots));
        }
        let path = snapshot_path();
        assert_eq!(path, snapshot_path());
        let snapshot = read_snapshot(&path).unwrap();
        assert!(snapshot
            .targets
            .contains_key(&normalized(&first).join("target")));
        assert!(snapshot
            .targets
            .contains_key(&normalized(&second).join("target")));
        assert!(snapshot.disk_observations.contains_key(&normalized(&first)));
        assert!(snapshot
            .disk_observations
            .contains_key(&normalized(&second)));
    }

    /// Issue #8121: one tick reads the shared file once, however many projects
    /// are open, and each project still gets its own capacity from it.
    #[test]
    fn one_census_read_serves_every_open_project() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let roots = ["first", "second"].map(|name| {
            let root = temp.path().join(name);
            std::fs::create_dir_all(root.join("target")).unwrap();
            std::fs::write(root.join("target/artifact"), [0_u8; 1]).unwrap();
            normalized(&root)
        });
        let mut probe = RuntimeProbe::default();
        for root in &roots {
            refresh_target_measurement(root, || probe.refresh_projects(&roots));
        }
        let direct = roots
            .each_ref()
            .map(|root| project_capacity(root, &BTreeSet::new(), 0));
        let census = CapacityCensus::read();
        std::fs::remove_file(snapshot_path()).unwrap();
        for (root, direct) in roots.iter().zip(direct) {
            let update = CapacityUpdate::read_from(&census, root, None);
            assert_eq!(update.capacity, direct);
        }
        let missing = CapacityUpdate::read_from(&CapacityCensus::read(), &roots[0], None);
        assert!(missing.capacity.reason.starts_with("snapshot_unavailable"));
    }

    #[test]
    fn missing_foreign_targets_and_failed_disks_do_not_block_auto_capacity() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let own = temp.path().join("own");
        let foreign = gwt_core::paths::gwt_projects_dir().join("foreign/pm/worktree");
        for root in [&own, &foreign] {
            std::fs::create_dir_all(root).unwrap();
        }
        std::fs::create_dir(own.join("target")).unwrap();
        let own = normalized(&own);
        let foreign = normalized(&foreign);
        // Windows resolves missing directories to their volume; an invalid drive
        // makes the disk probe fail without depending on host drive assignments.
        #[cfg(windows)]
        let unavailable = PathBuf::from(r"?:\unavailable");
        #[cfg(not(windows))]
        let unavailable = temp.path().join("unavailable");
        let now = epoch_seconds();
        let mut machine = snapshot(&own);
        machine.observed_at = now;
        machine.expires_at = now + SNAPSHOT_TTL_SECS;
        machine.inventory.sessions =
            vec![row(&foreign, "foreign-pm", MachineSessionRole::Pm, false)];
        let mut probe = RuntimeProbe {
            runtime_dir: capacity_directory(),
            machine_sample: Some(machine),
            machine_sample_completed_at: Some(Instant::now()),
            ..RuntimeProbe::default()
        };
        let sample = refresh_target_measurement(&own, || {
            probe.refresh_projects(&[own.clone(), foreign.clone(), unavailable.clone()])
        });
        assert_eq!(sample.targets[&foreign.join("target")].bytes, 0);
        assert_eq!(sample.targets[&own.join("target")].bytes, 0);
        let view = project_capacity(&own, &BTreeSet::new(), 0);
        assert!(view.measurement_complete, "{}", view.reason);
        assert_eq!(view.machine_budget, Some(8));
        assert_eq!(view.recommended_total_count, 7);
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs::default(),
        );
        monitor.set_agent_capacity(view.clone());
        assert_eq!(monitor.effective_max_active_agents(), 6);
        assert!(view.reason.contains("excluded"), "{}", view.reason);
        assert!(view.reason.contains(&unavailable.display().to_string()));

        let foreign_target = foreign.join("target");
        std::fs::write(&foreign_target, b"not a directory").unwrap();
        std::fs::write(own.join("target/artifact"), [0_u8; 7]).unwrap();
        let sample = refresh_target_measurement(&own, || probe.refresh(&own));
        assert_eq!(sample.targets[&own.join("target")].bytes, 7);
        assert!(!sample.targets.contains_key(&foreign_target));
        let view = project_capacity(&own, &BTreeSet::new(), 0);
        assert!(view.measurement_complete, "{}", view.reason);
        assert_eq!(view.recommended_total_count, 7);
        assert!(view.reason.contains(&foreign_target.display().to_string()));
        assert!(view.reason.contains("excluded from disk estimate"));
    }

    #[cfg(unix)]
    #[test]
    fn shared_runtime_symlink_does_not_share_mutable_capacity_observations_between_homes() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let production = tempfile::tempdir().unwrap();
        let isolated = tempfile::tempdir().unwrap();
        let _production_home = gwt_core::test_support::ScopedGwtHome::set(production.path());
        let runtime = gwt_core::paths::gwt_runtime_dir();
        std::fs::create_dir_all(&runtime).unwrap();
        let production_snapshot = snapshot_path();
        let production_lock = capacity_directory().join("agent-capacity.lock");
        std::fs::create_dir_all(production_snapshot.parent().unwrap()).unwrap();
        std::fs::write(&production_snapshot, b"production snapshot sentinel").unwrap();
        std::fs::write(&production_lock, b"production lock sentinel").unwrap();
        let _isolated_home = gwt_core::test_support::ScopedGwtHome::set(isolated.path());
        std::fs::create_dir_all(gwt_core::paths::gwt_home()).unwrap();
        std::os::unix::fs::symlink(&runtime, gwt_core::paths::gwt_runtime_dir()).unwrap();
        let root = isolated.path().join("project");
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("target/artifact"), [0_u8; 1]).unwrap();
        refresh_machine_capacity(&root).unwrap();
        assert_eq!(
            std::fs::read(&production_snapshot).unwrap(),
            b"production snapshot sentinel",
            "isolated observer must not overwrite production's live census"
        );
        assert_eq!(
            std::fs::read(production_lock).unwrap(),
            b"production lock sentinel"
        );
        assert_ne!(
            normalized(snapshot_path().parent().unwrap()),
            normalized(production_snapshot.parent().unwrap())
        );
    }

    #[test]
    fn failed_target_remeasurement_invalidates_last_good_sample_and_valid_retry_recovers() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("target/artifact"), [0_u8; 8]).unwrap();
        let root = normalized(&root);
        let target = root.join("target");
        let mut probe = RuntimeProbe::default();
        // Exercise the real filesystem and entry budget without racing the
        // scheduler against the production scan deadline or retrying a refresh.
        let mut refresh = || {
            probe
                .refresh_projects_with_scan(std::slice::from_ref(&root), |walk, remaining, _| {
                    walk.advance_with(remaining, || false)
                })
                .unwrap();
            read_snapshot(&snapshot_path()).unwrap()
        };
        let mut snapshot = refresh();
        assert_eq!(snapshot.targets[&target].bytes, 8);
        snapshot.targets.get_mut(&target).unwrap().observed_at =
            epoch_seconds() - TARGET_TTL_SECS / 2 - 1;
        gwt_github::cache::write_atomic(&snapshot_path(), &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
        std::fs::remove_dir_all(&target).unwrap();
        std::fs::write(&target, b"not a directory").unwrap();
        let failed = refresh();
        assert!(
            !failed.targets.contains_key(&target),
            "I/O failure invalidates a required measured target"
        );
        let view = project_capacity(&root, &BTreeSet::new(), 0);
        assert_eq!(view.recommended_worker_limit, 0);
        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("artifact"), [0_u8; 7]).unwrap();
        let recovered = refresh();
        assert_eq!(recovered.targets[&target].bytes, 7);
    }

    /// SPEC #3200 (PM 2026-11-12): a target whose refresh walk outlasts
    /// TARGET_TTL_SECS must stay published while that walk keeps advancing,
    /// without changing the scan budget or TTL, and must lapse when it stalls.
    fn refresh_with(
        probe: &mut RuntimeProbe,
        root: &Path,
        mut advance: impl FnMut(&mut usize) -> Option<u64>,
    ) -> MachineCapacitySnapshot {
        probe
            .refresh_projects_with_scan(
                std::slice::from_ref(&root.to_path_buf()),
                |_, remaining, _| Ok(advance(remaining)),
            )
            .unwrap();
        read_snapshot(&snapshot_path()).unwrap()
    }

    /// Simulate `seconds` passing for the published sample and the probe walk.
    /// `renewed` models the intervening ticks having renewed the lease.
    fn age_target(probe: &mut RuntimeProbe, target: &Path, seconds: u64, renewed: bool) {
        let mut snapshot = read_snapshot(&snapshot_path()).unwrap();
        let sample = snapshot.targets.get_mut(target).unwrap();
        sample.observed_at -= seconds;
        if !renewed {
            sample.refreshed_until = sample.refreshed_until.saturating_sub(seconds);
        }
        if let Some(walk) = probe.walks.get_mut(target) {
            walk.started_at = walk.started_at.saturating_sub(seconds);
        }
        gwt_github::cache::write_atomic(&snapshot_path(), &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
    }

    fn progressing(remaining: &mut usize) -> Option<u64> {
        *remaining -= 1;
        None
    }

    /// SPEC #3200 (PM 2026-11-12): a target whose refresh walk outlasts
    /// TARGET_TTL_SECS must stay published while that walk keeps advancing,
    /// without changing the scan budget or TTL, and must lapse when it stalls.
    #[test]
    fn progressing_target_refresh_keeps_the_completed_measurement_published_past_its_ttl() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("target")).unwrap();
        let root = normalized(&root);
        let target = root.join("target");
        let mut probe = RuntimeProbe::default();
        assert_eq!(
            refresh_with(&mut probe, &root, |_| Some(8)).targets[&target].bytes,
            8
        );
        // The refresh walk starts while the measurement is still valid.
        age_target(&mut probe, &target, TARGET_TTL_SECS / 2 + 1, false);
        let started = refresh_with(&mut probe, &root, progressing);
        assert_eq!(started.targets[&target].bytes, 8);
        // The walk outlasts the TTL but keeps advancing every tick.
        age_target(&mut probe, &target, TARGET_TTL_SECS / 2, true);
        let renewed = refresh_with(&mut probe, &root, progressing);
        assert_eq!(
            renewed.targets.get(&target).map(|sample| sample.bytes),
            Some(8),
            "an advancing refresh walk keeps the completed measurement published"
        );
        let disk = project_capacity(&root, &BTreeSet::new(), 0)
            .constraints
            .into_iter()
            .find(|row| row.resource == "disk")
            .unwrap();
        assert!(
            !disk.reason.contains("measured target unavailable"),
            "readers honour the refresh lease: {}",
            disk.reason
        );
        // A walk that receives no budget does not renew the lease.
        age_target(&mut probe, &target, SNAPSHOT_TTL_SECS, false);
        let lapsed = refresh_with(&mut probe, &root, |_| None);
        assert!(
            !lapsed.targets.contains_key(&target),
            "a stalled refresh walk lets the expired measurement lapse"
        );
    }

    /// Issue #8121: large targets were walked without a pause, 20 ms of every
    /// 5 s tick, for a size that hardly changes.
    #[test]
    fn a_costly_target_walk_rests_in_proportion_and_a_cheap_one_does_not() {
        assert_eq!(target_remeasure_after(1), TARGET_TTL_SECS / 2);
        assert_eq!(target_remeasure_after(20), 1_000);
        assert_eq!(target_remeasure_after(5_000), TARGET_REMEASURE_MAX_SECS);

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("target")).unwrap();
        let root = normalized(&root);
        let target = root.join("target");
        let mut probe = RuntimeProbe::default();
        for _ in 0..19 {
            refresh_with(&mut probe, &root, progressing);
        }
        let measured = refresh_with(&mut probe, &root, |remaining| {
            *remaining -= 1;
            Some(8)
        });
        assert_eq!(measured.targets[&target].remeasure_after(), 1_000);

        // Past the plain TTL it still counts, and no walk starts.
        age_target(&mut probe, &target, TARGET_TTL_SECS + 1, false);
        let resting = refresh_with(&mut probe, &root, |_| panic!("the walk must rest"));
        assert_eq!(resting.targets[&target].bytes, 8);
        assert!(project_capacity(&root, &BTreeSet::new(), 0)
            .constraints
            .iter()
            .all(|row| !row.reason.contains("measured target unavailable")));

        // The rest ends, and a removed target ends it early.
        age_target(&mut probe, &target, 400, false);
        assert_eq!(
            refresh_with(&mut probe, &root, |_| Some(9)).targets[&target].bytes,
            9
        );
        std::fs::remove_dir(&target).unwrap();
        assert_eq!(
            refresh_with(&mut probe, &root, |_| Some(0)).targets[&target].bytes,
            0
        );
    }

    #[test]
    fn a_target_nobody_uses_leaves_after_the_plain_ttl() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (used, closed) = (temp.path().join("used"), temp.path().join("closed"));
        for root in [&used, &closed] {
            std::fs::create_dir_all(root.join("target")).unwrap();
        }
        let (used, closed) = (normalized(&used), normalized(&closed));
        let now = epoch_seconds();
        let sample = TargetMeasurement {
            bytes: 8,
            observed_at: now - TARGET_TTL_SECS - 1,
            refreshed_until: 0,
            walk_ticks: 100,
            remeasure_after: TARGET_REMEASURE_MAX_SECS,
            last_requested_at: 0,
        };
        let mut snapshot = MachineCapacitySnapshot::default();
        for (root, last_requested_at) in [(&used, now - 1), (&closed, sample.observed_at)] {
            snapshot.targets.insert(
                root.join("target"),
                TargetMeasurement {
                    last_requested_at,
                    ..sample.clone()
                },
            );
        }
        std::fs::create_dir_all(capacity_directory()).unwrap();
        gwt_github::cache::write_atomic(&snapshot_path(), &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
        let next = refresh_with(&mut RuntimeProbe::default(), &used, |_| {
            panic!("the measurement in use is still resting")
        });
        assert!(next.targets.contains_key(&used.join("target")));
        assert!(!next.targets.contains_key(&closed.join("target")));

        // Opening it again does not bring the old size back.
        gwt_github::cache::write_atomic(&snapshot_path(), &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
        let next = refresh_with(&mut RuntimeProbe::default(), &closed, |_| Some(9));
        assert_eq!(next.targets[&closed.join("target")].bytes, 9);
    }

    #[test]
    fn refresh_walk_started_after_expiry_does_not_revive_the_measurement() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("target")).unwrap();
        let root = normalized(&root);
        let target = root.join("target");
        let now = epoch_seconds();
        let mut snapshot = MachineCapacitySnapshot::default();
        snapshot.targets.insert(
            target.clone(),
            TargetMeasurement {
                bytes: 8,
                observed_at: now - TARGET_TTL_SECS - 1,
                // Issue #6071: a lease that outlives a slow test run. With
                // `now + 1` a second-boundary crossing let the entry lapse.
                refreshed_until: now + 10 * SNAPSHOT_TTL_SECS,
                walk_ticks: 0,
                remeasure_after: 0,
                last_requested_at: now,
            },
        );
        std::fs::create_dir_all(capacity_directory()).unwrap();
        gwt_github::cache::write_atomic(&snapshot_path(), &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
        // A restarted probe has no walk that began inside the validity window.
        let mut probe = RuntimeProbe::default();
        probe
            .refresh_projects_with_scan(std::slice::from_ref(&root), |_, remaining, _| {
                *remaining -= 1;
                Ok(None)
            })
            .unwrap();
        let next = read_snapshot(&snapshot_path()).unwrap();
        assert_eq!(
            next.targets[&target].refreshed_until,
            now + 10 * SNAPSHOT_TTL_SECS,
            "a walk started after expiry must not extend the lease"
        );
    }

    /// The daemon and the app read the memory danger from the published file.
    #[test]
    fn a_refresh_publishes_that_memory_is_critical() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        MEMORY_IS_CRITICAL.set(true);
        let refreshed = RuntimeProbe::default()
            .refresh_projects_with_scan(std::slice::from_ref(&root), |_, _, _| Ok(Some(0)));
        MEMORY_IS_CRITICAL.set(false);
        refreshed.unwrap();
        assert!(read_snapshot(&snapshot_path()).unwrap().memory_critical);
    }

    /// A new process reuses the sample another one just published, and its
    /// counts of that sample's sessions are not added to the published ones.
    #[test]
    fn a_reused_sample_counts_its_sessions_once() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let root = normalized(&root);
        let refresh = || {
            RuntimeProbe::default()
                .refresh_projects_with_scan(std::slice::from_ref(&root), |_, _, _| Ok(Some(0)))
                .unwrap();
            read_snapshot(&snapshot_path()).unwrap()
        };
        let mut published = refresh();
        published.inventory.sessions = vec![row(&root, "pm", MachineSessionRole::Pm, false)];
        let bytes = serde_json::to_vec(&published).unwrap();
        gwt_github::cache::write_atomic(&snapshot_path(), &bytes).unwrap();
        for _ in 0..2 {
            let count = refresh().projects[&root].clone();
            assert_eq!((count.total, count.pm), (1, 1));
        }
    }
}
