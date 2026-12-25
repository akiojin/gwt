//! Read model and aggregation over the perf log (SPEC #3700 FR-007).
//!
//! The writer side ([`super::record::PerfRecord`]) is serialize-only by design:
//! it must never be able to read a record back into the hot path. Reading is a
//! separate, tolerant model that skips malformed lines rather than failing a
//! whole day of history.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

use gwt_core::paths::gwt_logs_dir;
use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use super::{budget::PerfBudgets, route::PerfRoute, OPERATION_ROLE_MUTATION, OPERATION_ROLE_READ};

/// Schema version of the `perf.summary` / `perf.violations` payloads.
pub const PERF_SUMMARY_SCHEMA_VERSION: u32 = 1;

const RECORD_TYPE_SAMPLE: &str = "sample";
const RECORD_TYPE_VIOLATION: &str = "violation";

/// Directory holding the daily perf logs.
pub fn perf_log_dir() -> PathBuf {
    gwt_logs_dir().join("perf")
}

/// One line of the perf log, read back tolerantly.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct PerfLogRecord {
    /// Writer schema version.
    pub schema_version: u32,
    /// `sample` or `violation`.
    #[serde(rename = "type")]
    pub record_type: String,
    /// When the measurement was taken.
    pub timestamp: UtcTimestamp,
    /// `ui`, `op` or `resource`.
    pub stream: String,
    /// Sanitized target name.
    pub target: String,
    /// Measured value.
    pub value: f64,
    /// `ms`, `percent` or `bytes`.
    pub unit: String,
    /// Optional sub-classification, e.g. the read/mutation role of a gwtd op.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Budget that was exceeded (violations only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<f64>,
    /// Length of the over-budget run (violations only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consecutive_count: Option<u32>,
    /// Wall-clock length of the over-budget run (violations only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    /// Shared detector version; absent on legacy or unverified measurements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detector_version: Option<u32>,
    /// Startup correlation and phase boundaries, absent on older samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<super::startup::StartupSample>,
    /// Developer Mode was recording details. Such a value shows where time
    /// goes; it is no evidence for or against a budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer_mode: Option<super::developer::Stage>,
}

impl PerfLogRecord {
    /// Whether this record is a sustained budget violation.
    pub fn is_violation(&self) -> bool {
        self.record_type == RECORD_TYPE_VIOLATION
    }

    /// Whether this record is a plain measurement.
    pub fn is_sample(&self) -> bool {
        self.record_type == RECORD_TYPE_SAMPLE
    }
}

/// Period, stream and target selection applied while reading.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PerfFilter {
    /// Drop records older than this instant.
    pub since: Option<UtcTimestamp>,
    /// Keep only this stream (`ui` / `op` / `resource`).
    pub stream: Option<String>,
    /// Keep only targets containing this substring.
    pub target: Option<String>,
}

impl PerfFilter {
    fn matches(&self, record: &PerfLogRecord) -> bool {
        if let Some(since) = self.since {
            if record.timestamp < since {
                return false;
            }
        }
        if let Some(stream) = self.stream.as_deref() {
            if record.stream != stream {
                return false;
            }
        }
        if let Some(target) = self.target.as_deref() {
            if !record.target.contains(target) {
                return false;
            }
        }
        true
    }
}

/// Read every perf record in `dir` that satisfies `filter`.
///
/// Unreadable files and malformed lines are skipped: a truncated tail from a
/// process that was killed mid-write must not hide the rest of the history.
/// The result is ordered oldest first.
pub fn read_records_from_dir(dir: &Path, filter: &PerfFilter) -> io::Result<Vec<PerfLogRecord>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("perf-") && name.ends_with(".jsonl"))
        })
        .collect();
    paths.sort();

    let mut records = Vec::new();
    for path in paths {
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        for line in contents.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<PerfLogRecord>(line) else {
                continue;
            };
            if filter.matches(&record) {
                records.push(record);
            }
        }
    }

    records.sort_by_key(|record| record.timestamp);
    Ok(records)
}

/// Read every perf record from the default perf log directory.
pub fn read_records(filter: &PerfFilter) -> io::Result<Vec<PerfLogRecord>> {
    read_records_from_dir(&perf_log_dir(), filter)
}

/// Aggregated latency for one stream/target pair.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerfTargetSummary {
    /// Stream the target belongs to.
    pub stream: String,
    /// Target name as written to the perf log.
    pub target: String,
    /// Unit shared by the aggregated samples.
    pub unit: String,
    /// Number of samples aggregated.
    pub count: usize,
    /// Median sample.
    pub p50: f64,
    /// 95th percentile sample.
    pub p95: f64,
    /// Worst sample observed.
    pub worst: f64,
    /// Budget in force for this target, when one is defined.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<f64>,
    /// Whether the budget is route-specific or a shared class default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_source: Option<&'static str>,
    /// Whether `p95` exceeds `budget`.
    pub over_budget: bool,
    /// Samples taken under Developer Mode. Only a target with zero of them can
    /// be judged against its budget (SPEC developer-mode FR-003).
    pub developer_mode_count: usize,
    /// Sustained violations recorded for this target in the same period.
    pub violations: usize,
}

/// Full `perf.summary` payload.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerfSummary {
    /// Payload schema version.
    pub schema_version: u32,
    /// Lower bound of the aggregated period, when one was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<UtcTimestamp>,
    /// Total samples aggregated.
    pub sample_count: usize,
    /// Total violations in the same period.
    pub violation_count: usize,
    /// Routes named by AC-1 that produced no sample in this period.
    pub missing_routes: Vec<String>,
    /// Per-target aggregates, worst p95 first.
    pub targets: Vec<PerfTargetSummary>,
    /// Rules in force, including targets absent from this period.
    pub monitoring_rules: Vec<PerfMonitoringRule>,
    /// Distinguishes shared detection from legacy or unverified samples.
    pub detector_coverage: PerfDetectorCoverage,
}

/// Full `perf.violations` payload.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerfViolationsReport {
    /// Payload schema version.
    pub schema_version: u32,
    /// Lower bound of the reported period, when one was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<UtcTimestamp>,
    /// Number of violations reported.
    pub count: usize,
    /// The violations themselves, oldest first.
    pub violations: Vec<PerfLogRecord>,
    /// Zero violations alone do not prove that detection covered the period.
    pub detector_coverage: PerfDetectorCoverage,
}

/// A route budget or the common budget applied to an operation class.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerfMonitoringRule {
    /// Stream to which this rule applies.
    pub stream: &'static str,
    /// Exact route target or the operation wildcard.
    pub target: String,
    /// Operation classification, absent for route rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    /// Effective ceiling in milliseconds.
    pub budget: f64,
    /// Identifies common class budgets that have not been tuned per operation.
    pub budget_source: &'static str,
}

/// Detection coverage for the samples selected by the report filters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerfDetectorCoverage {
    /// Includes legacy collectors and fail-open samples without shared detection.
    pub legacy_sample_count: usize,
    /// Samples marked as evaluated by the shared detector.
    pub shared_sample_count: usize,
    /// Explains why absence of violations is inconclusive for unverified samples.
    pub note: &'static str,
}

impl PerfDetectorCoverage {
    fn from_records(records: &[PerfLogRecord]) -> Self {
        let mut coverage = Self {
            legacy_sample_count: 0,
            shared_sample_count: 0,
            note: "Legacy or unverified samples may omit violations; zero violations does not establish compliance for them.",
        };
        for record in records.iter().filter(|record| record.is_sample()) {
            if record.detector_version == Some(1) {
                coverage.shared_sample_count += 1;
            } else {
                coverage.legacy_sample_count += 1;
            }
        }
        coverage
    }
}

fn route_budget_source(route: PerfRoute) -> &'static str {
    match route {
        PerfRoute::ProjectSwitch | PerfRoute::PaneClose | PerfRoute::PromptSend => {
            "interaction_class_default"
        }
        _ => "route_specific",
    }
}

fn budget_source(target: &str, role: Option<&str>) -> Option<&'static str> {
    if let Some(route) = PerfRoute::from_target(target) {
        return Some(route_budget_source(route));
    }
    if super::path_budget::budget_for_target(target).is_some() {
        return Some("path_specific");
    }
    match role {
        Some(OPERATION_ROLE_READ | OPERATION_ROLE_MUTATION) => Some("operation_class_default"),
        _ => None,
    }
}

fn monitoring_rules(budgets: &PerfBudgets) -> Vec<PerfMonitoringRule> {
    let mut rules: Vec<_> = PerfRoute::ALL
        .into_iter()
        .map(|route| PerfMonitoringRule {
            stream: "ui",
            target: route.target(),
            role: None,
            budget: route.budget_ms(budgets),
            budget_source: route_budget_source(route),
        })
        .collect();
    for path in super::path_budget::PATH_BUDGETS {
        if let super::path_budget::MeasuredBy::PerfLog(target) = path.measured_by {
            rules.push(PerfMonitoringRule {
                stream: if target.starts_with("phase:gwtd:") {
                    "op"
                } else {
                    "ui"
                },
                target: target.to_string(),
                role: None,
                budget: path.budget_ms,
                budget_source: "path_specific",
            });
        }
    }
    for (role, budget) in [
        (OPERATION_ROLE_READ, budgets.gwtd_read_p95_ms),
        (OPERATION_ROLE_MUTATION, budgets.gwtd_mutation_p95_ms),
    ] {
        rules.push(PerfMonitoringRule {
            stream: "op",
            target: "gwtd:*".to_string(),
            role: Some(role),
            budget,
            budget_source: "operation_class_default",
        });
    }
    rules
}

/// Budget in force for a target, or `None` when the target is unbudgeted.
pub fn budget_for_target(target: &str, role: Option<&str>, budgets: &PerfBudgets) -> Option<f64> {
    if let Some(route) = PerfRoute::from_target(target) {
        return Some(route.budget_ms(budgets));
    }
    if let Some(budget) = super::path_budget::budget_for_target(target) {
        return Some(budget);
    }
    match role {
        Some(OPERATION_ROLE_READ) => Some(budgets.gwtd_read_p95_ms),
        Some(OPERATION_ROLE_MUTATION) => Some(budgets.gwtd_mutation_p95_ms),
        _ => None,
    }
}

/// Nearest-rank percentile over an unsorted slice.
///
/// Returns `0.0` for an empty slice; `quantile` is clamped to `0.0..=1.0`.
pub fn percentile(values: &[f64], quantile: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let quantile = quantile.clamp(0.0, 1.0);
    let rank = (quantile * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

/// Aggregate records into the `perf.summary` payload.
pub fn summarize(
    records: &[PerfLogRecord],
    budgets: &PerfBudgets,
    since: Option<UtcTimestamp>,
) -> PerfSummary {
    // Indexed by stream+target so aggregation stays linear in the record count
    // regardless of how many distinct targets a long period accumulated.
    let mut index: HashMap<(String, String), usize> = HashMap::new();
    let mut buckets: Vec<Bucket> = Vec::new();

    for record in records.iter().filter(|record| record.is_sample()) {
        let key = (record.stream.clone(), record.target.clone());
        let slot = *index.entry(key).or_insert_with(|| {
            buckets.push(Bucket::new(record));
            buckets.len() - 1
        });
        buckets[slot].values.push(record.value);
        buckets[slot].developer_mode_count += usize::from(record.developer_mode.is_some());
    }

    for record in records.iter().filter(|record| record.is_violation()) {
        let key = (record.stream.clone(), record.target.clone());
        let slot = *index.entry(key).or_insert_with(|| {
            buckets.push(Bucket::new(record));
            buckets.len() - 1
        });
        buckets[slot].violations += 1;
    }

    let mut targets: Vec<PerfTargetSummary> = buckets
        .into_iter()
        .map(|bucket| bucket.finish(budgets))
        .collect();
    targets.sort_by(|left, right| {
        right
            .p95
            .partial_cmp(&left.p95)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.target.cmp(&right.target))
    });

    let missing_routes = PerfRoute::ALL
        .into_iter()
        .filter(|route| {
            let target = route.target();
            !targets
                .iter()
                .any(|summary| summary.target == target && summary.count > 0)
        })
        .map(|route| route.name().to_string())
        .collect();

    PerfSummary {
        schema_version: PERF_SUMMARY_SCHEMA_VERSION,
        since,
        sample_count: records.iter().filter(|record| record.is_sample()).count(),
        violation_count: records
            .iter()
            .filter(|record| record.is_violation())
            .count(),
        missing_routes,
        targets,
        monitoring_rules: monitoring_rules(budgets),
        detector_coverage: PerfDetectorCoverage::from_records(records),
    }
}

/// Collect the violations of a period into the `perf.violations` payload.
pub fn violations(records: &[PerfLogRecord], since: Option<UtcTimestamp>) -> PerfViolationsReport {
    let violations: Vec<PerfLogRecord> = records
        .iter()
        .filter(|record| record.is_violation())
        .cloned()
        .collect();

    PerfViolationsReport {
        schema_version: PERF_SUMMARY_SCHEMA_VERSION,
        since,
        count: violations.len(),
        violations,
        detector_coverage: PerfDetectorCoverage::from_records(records),
    }
}

struct Bucket {
    stream: String,
    target: String,
    unit: String,
    role: Option<String>,
    values: Vec<f64>,
    developer_mode_count: usize,
    violations: usize,
}

impl Bucket {
    fn new(record: &PerfLogRecord) -> Self {
        Self {
            stream: record.stream.clone(),
            target: record.target.clone(),
            unit: record.unit.clone(),
            role: record.role.clone(),
            values: Vec::new(),
            developer_mode_count: 0,
            violations: 0,
        }
    }

    fn finish(self, budgets: &PerfBudgets) -> PerfTargetSummary {
        let budget = budget_for_target(&self.target, self.role.as_deref(), budgets);
        let budget_source = budget_source(&self.target, self.role.as_deref());
        let p95 = percentile(&self.values, 0.95);
        let worst = self
            .values
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);

        PerfTargetSummary {
            stream: self.stream,
            target: self.target,
            unit: self.unit,
            count: self.values.len(),
            p50: percentile(&self.values, 0.5),
            p95,
            worst: if self.values.is_empty() { 0.0 } else { worst },
            over_budget: budget.is_some_and(|budget| p95 > budget) && !self.values.is_empty(),
            budget,
            budget_source,
            developer_mode_count: self.developer_mode_count,
            violations: self.violations,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn at(hour: u32, minute: u32) -> UtcTimestamp {
        gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 9, 8, hour, minute, 0)
            .expect("valid timestamp")
    }

    fn sample_line(timestamp: UtcTimestamp, stream: &str, target: &str, value: f64) -> String {
        serde_json::json!({
            "schema_version": 1,
            "type": "sample",
            "timestamp": timestamp,
            "stream": stream,
            "target": target,
            "value": value,
            "unit": "ms"
        })
        .to_string()
    }

    fn write_log(dir: &Path, day: &str, lines: &[String]) {
        fs::create_dir_all(dir).expect("create perf dir");
        let mut body = lines.join("\n");
        body.push('\n');
        fs::write(dir.join(format!("perf-{day}.jsonl")), body).expect("write perf log");
    }

    #[test]
    fn reads_every_daily_file_oldest_first_and_skips_malformed_lines() {
        let home = tempfile::tempdir().expect("tempdir");
        let dir = home.path().join("perf");
        write_log(
            &dir,
            "2026-09-07",
            &[sample_line(at(9, 0), "ui", "route:search", 10.0)],
        );
        write_log(
            &dir,
            "2026-09-08",
            &[
                "{ this is not json".to_string(),
                String::new(),
                sample_line(at(10, 0), "ui", "route:search", 20.0),
            ],
        );

        let records =
            read_records_from_dir(&dir, &PerfFilter::default()).expect("read perf records");

        assert_eq!(records.len(), 2);
        assert_eq!(records[0].value, 10.0);
        assert_eq!(records[1].value, 20.0);
    }

    #[test]
    fn a_missing_perf_directory_reads_as_an_empty_history() {
        let home = tempfile::tempdir().expect("tempdir");

        let records = read_records_from_dir(&home.path().join("absent"), &PerfFilter::default())
            .expect("missing dir is not an error");

        assert!(records.is_empty());
    }

    #[test]
    fn filters_narrow_by_period_stream_and_target() {
        let home = tempfile::tempdir().expect("tempdir");
        let dir = home.path().join("perf");
        write_log(
            &dir,
            "2026-09-08",
            &[
                sample_line(at(9, 0), "ui", "route:search", 10.0),
                sample_line(at(11, 0), "ui", "route:pane.close", 20.0),
                sample_line(at(11, 0), "op", "gwtd:issue.view", 30.0),
            ],
        );

        let since_only = read_records_from_dir(
            &dir,
            &PerfFilter {
                since: Some(at(10, 0)),
                ..PerfFilter::default()
            },
        )
        .expect("read");
        assert_eq!(since_only.len(), 2);

        let stream_only = read_records_from_dir(
            &dir,
            &PerfFilter {
                stream: Some("op".to_string()),
                ..PerfFilter::default()
            },
        )
        .expect("read");
        assert_eq!(stream_only.len(), 1);
        assert_eq!(stream_only[0].target, "gwtd:issue.view");

        let target_only = read_records_from_dir(
            &dir,
            &PerfFilter {
                target: Some("route:".to_string()),
                ..PerfFilter::default()
            },
        )
        .expect("read");
        assert_eq!(target_only.len(), 2);
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let values: Vec<f64> = (1..=100).map(f64::from).collect();

        assert_eq!(percentile(&values, 0.5), 50.0);
        assert_eq!(percentile(&values, 0.95), 95.0);
        assert_eq!(percentile(&values, 1.0), 100.0);
        assert_eq!(percentile(&[], 0.95), 0.0);
        assert_eq!(percentile(&[7.0], 0.95), 7.0);
    }

    #[test]
    fn summary_reports_p50_p95_worst_and_budget_state_per_target() {
        let budgets = PerfBudgets::default();
        let mut records: Vec<PerfLogRecord> = (1..=100)
            .map(|step| PerfLogRecord {
                schema_version: 1,
                record_type: "sample".to_string(),
                timestamp: at(10, 0),
                stream: "ui".to_string(),
                target: "route:project.switch".to_string(),
                value: f64::from(step),
                unit: "ms".to_string(),
                role: None,
                budget: None,
                consecutive_count: None,
                duration_seconds: None,
                detector_version: None,
                startup: None,
                developer_mode: None,
            })
            .collect();
        records.push(PerfLogRecord {
            schema_version: 1,
            record_type: "violation".to_string(),
            timestamp: at(10, 1),
            stream: "ui".to_string(),
            target: "route:project.switch".to_string(),
            value: 300.0,
            unit: "ms".to_string(),
            role: None,
            budget: Some(100.0),
            consecutive_count: Some(3),
            duration_seconds: Some(1.5),
            detector_version: None,
            startup: None,
            developer_mode: None,
        });

        let summary = summarize(&records, &budgets, Some(at(9, 0)));

        assert_eq!(summary.sample_count, 100);
        assert_eq!(summary.violation_count, 1);
        assert_eq!(summary.targets.len(), 1);
        let target = &summary.targets[0];
        assert_eq!(target.target, "route:project.switch");
        assert_eq!(target.count, 100);
        assert_eq!(target.p50, 50.0);
        assert_eq!(target.p95, 95.0);
        assert_eq!(target.worst, 100.0);
        assert_eq!(target.budget, Some(100.0));
        assert!(!target.over_budget);
        assert_eq!(target.violations, 1);
    }

    #[test]
    fn summary_flags_a_p95_over_its_budget() {
        let records: Vec<PerfLogRecord> = (0..10)
            .map(|_| PerfLogRecord {
                schema_version: 1,
                record_type: "sample".to_string(),
                timestamp: at(10, 0),
                stream: "ui".to_string(),
                target: "route:pane.close".to_string(),
                value: 250.0,
                unit: "ms".to_string(),
                role: None,
                budget: None,
                consecutive_count: None,
                duration_seconds: None,
                detector_version: None,
                startup: None,
                developer_mode: None,
            })
            .collect();

        let summary = summarize(&records, &PerfBudgets::default(), None);

        assert!(summary.targets[0].over_budget);
    }

    #[test]
    fn summary_names_the_ac_1_routes_that_produced_no_sample() {
        let records = vec![PerfLogRecord {
            schema_version: 1,
            record_type: "sample".to_string(),
            timestamp: at(10, 0),
            stream: "ui".to_string(),
            target: "route:startup".to_string(),
            value: 900.0,
            unit: "ms".to_string(),
            role: None,
            budget: None,
            consecutive_count: None,
            duration_seconds: None,
            detector_version: None,
            startup: None,
            developer_mode: None,
        }];

        let summary = summarize(&records, &PerfBudgets::default(), None);

        assert!(!summary.missing_routes.contains(&"startup".to_string()));
        assert!(summary.missing_routes.contains(&"search".to_string()));
        assert_eq!(summary.missing_routes.len(), PerfRoute::ALL.len() - 1);
    }

    #[test]
    fn operation_budgets_are_resolved_from_the_recorded_role() {
        let budgets = PerfBudgets::default();

        assert_eq!(
            budget_for_target("gwtd:issue.view", Some(OPERATION_ROLE_READ), &budgets),
            Some(100.0)
        );
        assert_eq!(
            budget_for_target("gwtd:pr.create", Some(OPERATION_ROLE_MUTATION), &budgets),
            Some(500.0)
        );
        assert_eq!(budget_for_target("gwtd:issue.view", None, &budgets), None);
        assert_eq!(
            budget_for_target("route:search", None, &budgets),
            Some(super::super::route::DEFAULT_SEARCH_BUDGET_MS)
        );
    }

    #[test]
    fn operation_summary_identifies_its_budget_as_an_untuned_class_default() {
        let record: PerfLogRecord = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "type": "sample",
            "timestamp": at(10, 0),
            "stream": "op",
            "target": "gwtd:search",
            "role": "read",
            "value": 10_000.0,
            "unit": "ms"
        }))
        .expect("operation sample");
        let budgets = PerfBudgets {
            gwtd_read_p95_ms: 250.0,
            ..PerfBudgets::default()
        };

        let payload =
            serde_json::to_value(summarize(&[record], &budgets, None)).expect("summary JSON");

        assert_eq!(payload["targets"][0]["budget"], 250.0);
        assert_eq!(
            payload["targets"][0]["budget_source"], "operation_class_default",
            "a class-wide override is still not an individually tuned operation budget"
        );
    }

    #[test]
    fn summary_lists_all_route_and_operation_rules_even_without_samples() {
        let budgets = PerfBudgets::default();
        let payload = serde_json::to_value(summarize(&[], &budgets, None)).expect("summary JSON");
        let rules = payload["monitoring_rules"]
            .as_array()
            .expect("monitoring rules");

        let paths: Vec<_> = super::super::path_budget::PATH_BUDGETS
            .iter()
            .filter_map(|path| match path.measured_by {
                super::super::path_budget::MeasuredBy::PerfLog(target) => {
                    Some((target, path.budget_ms))
                }
                super::super::path_budget::MeasuredBy::BrowserDriver(_) => None,
            })
            .collect();
        assert_eq!(rules.len(), PerfRoute::ALL.len() + paths.len() + 2);
        for (target, budget) in paths {
            let rule = rules
                .iter()
                .find(|rule| rule["target"] == target)
                .expect("every recorded path has a rule even when unmeasured");
            assert_eq!(rule["budget"], budget);
            assert_eq!(rule["budget_source"], "path_specific");
        }
        for route in PerfRoute::ALL {
            let rule = rules
                .iter()
                .find(|rule| rule["target"] == route.target())
                .expect("every instrumented route has a rule even when unmeasured");
            assert_eq!(rule["stream"], "ui");
            assert_eq!(rule["budget"], route.budget_ms(&budgets));
        }
        let read = rules
            .iter()
            .find(|rule| rule["target"] == "gwtd:*" && rule["role"] == "read")
            .expect("read-only operation rule");
        let mutation = rules
            .iter()
            .find(|rule| rule["target"] == "gwtd:*" && rule["role"] == "mutation")
            .expect("mutation operation rule");
        assert_eq!(read["budget"], budgets.gwtd_read_p95_ms);
        assert_eq!(mutation["budget"], budgets.gwtd_mutation_p95_ms);
        assert_eq!(read["budget_source"], "operation_class_default");
        assert_eq!(mutation["budget_source"], "operation_class_default");
    }

    #[test]
    fn violations_report_keeps_only_violation_records() {
        let records = vec![
            PerfLogRecord {
                schema_version: 1,
                record_type: "sample".to_string(),
                timestamp: at(10, 0),
                stream: "ui".to_string(),
                target: "route:search".to_string(),
                value: 10.0,
                unit: "ms".to_string(),
                role: None,
                budget: None,
                consecutive_count: None,
                duration_seconds: None,
                detector_version: None,
                startup: None,
                developer_mode: None,
            },
            PerfLogRecord {
                schema_version: 1,
                record_type: "violation".to_string(),
                timestamp: at(10, 1),
                stream: "ui".to_string(),
                target: "route:search".to_string(),
                value: 5_000.0,
                unit: "ms".to_string(),
                role: None,
                budget: Some(2_000.0),
                consecutive_count: Some(3),
                duration_seconds: Some(4.0),
                detector_version: None,
                startup: None,
                developer_mode: None,
            },
        ];

        let report = violations(&records, None);

        assert_eq!(report.count, 1);
        assert_eq!(report.violations[0].value, 5_000.0);
        assert_eq!(report.violations[0].budget, Some(2_000.0));
    }
}
