//! Read-only usage observations, applied by the existing Monitor prefs owner.

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderUsageSnapshot {
    pub accounts: Vec<gwt_core::usage::ProviderUsage>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MonitorWindowSnapshotRequest {
    pub snapshot: crate::IssueMonitorWindowSnapshot,
    pub targets: Vec<super::owner::CloseExactRequest>,
}

impl super::owner::ProjectRuntime {
    pub(super) fn enrich_monitor_window_snapshot(&self, mut request: MonitorWindowSnapshotRequest) -> crate::IssueMonitorWindowSnapshot {
        // The canvas is complete, including retained and dormant windows. Only
        // the runtime facts of the exact GUI receipt may be refreshed here.
        for window in &mut request.snapshot.windows {
            let Some(target) = request.targets.iter().find(|target| target.pane_id == window.window_id) else { continue; };
            let Some(pane) = self.panes.get(&target.pane_id) else { continue; };
            if pane.incarnation != target.incarnation || pane.identity != target.identity
                || pane.session.as_ref().map(|session| session.id.as_str()) != target.session_id.as_deref() { continue; }
            if let Some(status) = self.window_status(&target.pane_id) { window.status = status; }
            window.hold_reason = self.pane_hold_reason(&target.pane_id);
            window.last_output_at = self.observation.last_output_at.get(&target.pane_id)
                .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        }
        request.snapshot
    }

    pub(super) fn publish_monitor_window_snapshot(&self, request: MonitorWindowSnapshotRequest) -> Result<(), String> {
        let snapshot = self.enrich_monitor_window_snapshot(request);
        crate::daemon_publisher::publish_issue_monitor_window_snapshot(&self.project_root, &snapshot).map_err(|error| error.to_string())
    }

    pub(super) fn publish_provider_usage_observation(&self, accounts: &[gwt_core::usage::ProviderUsage], now: chrono::DateTime<chrono::Utc>) {
        // An unconfigured Monitor has no state to reconcile. In particular,
        // ordinary terminal usage must not bootstrap a second worker here.
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&self.project_root);
        if !prefs_path.exists() { return; }
        let payload = crate::runtime_daemon_events::issue_monitor_payload("control", serde_json::json!({
            "provider_usage": { "accounts": accounts, "at": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) }
        }), std::process::id());
        if let Err(error) = crate::daemon_publisher::publish_issue_monitor_control(&self.project_root, payload) {
            tracing::warn!(%error, "provider usage recovery could not be persisted; next poll retries");
        }
    }
}

/// Run on the existing Monitor control worker under its existing prefs lease.
/// No independent prefs writer, telemetry fetch, or authority grant is created.
pub(crate) fn reconcile_monitor_provider_usage(
    monitor: &mut crate::IssueMonitorState,
    accounts: &[gwt_core::usage::ProviderUsage],
    now: &str,
) -> bool {
    let mut changed = false;
    for account in accounts { changed |= monitor.reconcile_provider_usage(account, now); }
    let prefs = monitor.prefs();
    let admission_holds = prefs.launch_admission_provider_quota_holds(now, |_| true);
    for (provider, evidence) in &prefs.provider_quota_hold_evidence {
        if !admission_holds.contains_key(provider)
            || !crate::issue_monitor::provider_reports_healthy_for_agent(provider, accounts) { continue; }
        let reading_is_newer = accounts.iter().filter(|account| {
            Some(account.provider) == crate::issue_monitor::usage_provider_for_agent(provider)
        }).filter_map(|account| account.fetched_at).zip(
            chrono::DateTime::parse_from_rfc3339(&evidence.recorded_at).ok().map(|recorded| recorded.with_timezone(&chrono::Utc))
        ).any(|(fetched, recorded)| fetched > recorded);
        if reading_is_newer { changed |= monitor.hasten_provider_quota_reverification(provider, now); }
    }
    changed
}
