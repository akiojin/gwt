//! Monitor commits made by the fixed project's physical owner.
use super::launch_payload::LaunchFeedbackContext;
use crate::monitor_duplicate_runtime::HeldMonitorPromptSession;
use crate::runtime_daemon_events::{SchedulerAgentFailureSource, SchedulerControlPublishError};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[derive(Clone)]
pub(crate) struct MonitorLaunch {
    pub root: PathBuf,
    pub id: String,
    pub incarnation: u64,
    pub session_id: String,
    pub agent_id: String,
    pub materializer_id: String,
    pub feedback: LaunchFeedbackContext,
    pub current: Arc<AtomicBool>,
    pub source: Option<SchedulerAgentFailureSource>,
}

pub(crate) fn publish(
    root: &std::path::Path,
    payload: Value,
) -> Result<(), SchedulerControlPublishError> {
    crate::daemon_publisher::publish_durable_scheduler_control(
        root,
        crate::runtime_daemon_events::scheduler_payload("control", payload, std::process::id()),
    )
}

pub(crate) fn capture_restored_launch(
    root: &Path,
    id: &str,
    incarnation: u64,
    materializer_id: &str,
    current: Arc<AtomicBool>,
    source: &gwt_agent::Session,
    row: Option<&crate::PersistedWindowState>,
) -> Result<Option<MonitorLaunch>, String> {
    let Some(row) = row.filter(|row| row.session_id.as_deref() == Some(source.id.as_str())) else {
        return Ok(None);
    };
    let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .map_err(|error| error.to_string())?;
    let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
    let Some(issue) = restored_issue_number(&monitor, source, id, row) else {
        return Ok(None);
    };
    let captured = SchedulerAgentFailureSource::Bound {
        issue_number: issue,
        identity: monitor.launch_identity(issue),
    };
    if !captured.matches(&monitor, id) {
        return Ok(None);
    }
    Ok(Some(MonitorLaunch {
        root: root.into(),
        id: id.into(),
        incarnation,
        session_id: source.id.clone(),
        agent_id: source.agent_id.command().into(),
        materializer_id: materializer_id.into(),
        current,
        feedback: LaunchFeedbackContext {
            client_id: "__issue_monitor__".into(),
            title: "Scheduler".into(),
            scheduler_issue_number: Some(issue),
            scheduler_delivery_id: None,
            scheduler_project_root: Some(root.into()),
            scheduler_session_mode: Some(source.session_mode),
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            scheduler_review_dispatch: false,
            pending_review_dispatch: None,
        },
        source: Some(captured),
    }))
}

/// Only a current launch for this exact saved Session can own its restore.
/// Historical Session/branch links and the retained launch ledger are not live launches.
pub(super) fn restored_issue_number(
    monitor: &crate::SchedulerState,
    source: &gwt_agent::Session,
    window_id: &str,
    row: &crate::PersistedWindowState,
) -> Option<u64> {
    if row.session_id.as_deref() != Some(source.id.as_str())
        || crate::pm_registry::is_canonical_pm_worktree(&source.worktree_path)
    {
        return None;
    }
    monitor.launched_window_issue(window_id).or_else(|| {
        // gwt ended again before the launch named the restored window.
        monitor
            .issue_of_restored_session(&source.id)
            .filter(|issue| row.linked_issue_number == Some(*issue))
    })
}

pub(crate) fn launch_failure_message(detail: &str) -> String {
    let detail = super::launch::sanitize_launch_log_error(detail);
    if crate::scheduler::is_git_https_auth_error(&detail) {
        crate::scheduler::git_https_auth_setup_message(&detail)
    } else {
        detail
    }
}

/// Settle a first facts rejection without constructing a Session, grant or PTY.
/// All payload fields are expectations; the owner proves the refusal again.
pub(crate) fn reject_preflight_launch(
    root: &Path,
    id: &str,
    materializer_id: &str,
    current: Arc<AtomicBool>,
    request: &super::events::OwnerMonitorLaunchRejection,
    snapshot: crate::SchedulerWindowSnapshot,
    #[cfg(any(test, feature = "test-gh-guard"))] checkpoint: Option<(
        Arc<super::test_support::OwnerLaunchCheckpoint>,
        crate::agent_capability::AgentCapabilityIssuer,
    )>,
) -> super::events::OwnerReply {
    let expected = request.expected_delivery.as_deref();
    let issue = expected
        .map(|delivery| delivery.issue_number)
        .or_else(|| {
            request
                .expected_handoff
                .as_deref()
                .map(|handoff| handoff.issue_number)
        })
        .filter(|issue| *issue != 0)
        .ok_or("Monitor preflight rejection has no Issue")?;
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let unbound = |prefs: &crate::SchedulerPrefs| {
        let monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        let identity = monitor.launch_identity(issue);
        !identity.active
            && identity.claim_id.is_none()
            && identity.delivery_id.is_none()
            && identity.window_id.is_none()
            && !prefs
                .pending_launch_deliveries
                .iter()
                .any(|delivery| delivery.issue_number == issue)
            && monitor.conflicting_launch_window_owner(issue, id).is_none()
    };
    let settle = |source: Option<&gwt_agent::Session>| -> super::events::OwnerReply {
        if !current.load(Ordering::Acquire) {
            return Err("Monitor preflight rejection is no longer current".into());
        }
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(root);
        let prefs = crate::load_scheduler_prefs(&prefs_path).map_err(|error| error.to_string())?;
        if let Some(expected) = expected {
            if prefs
                .pending_launch_deliveries
                .iter()
                .find(|delivery| delivery.issue_number == issue)
                != Some(expected)
                || expected.materializer_id.is_some()
                || expected.materializer_pid.is_some()
                || expected.materializer_window_id.is_some()
                || expected.materialized_window_id.is_some()
                || expected.workspace_durable_window_id.is_some()
                || request.expected_profile_readset.is_some()
                || prefs.effective_launch_profiles().first() != request.expected_profile.as_ref()
            {
                return Err("Monitor preflight delivery, claim or profile changed".into());
            }
        } else {
            let (head, pool) = request
                .expected_profile_readset
                .as_ref()
                .ok_or("answer rejection has no original profile readset")?;
            if (prefs.launch_profile == *head && prefs.launch_profiles == *pool) || !unbound(&prefs)
            {
                return Err(
                    "answer rejection profile change or unbound admission is not confirmed".into(),
                );
            }
        }
        let (environment, _) = gwt_agent::LaunchEnvironment::for_project(
            &gwt_core::paths::gwt_config_path(),
            root,
            gwt_agent::LaunchRuntimeTarget::Host,
        )?
        .into_parts();
        let detail = if request.preparation_exhausted {
            if expected.is_none() || request.expected_handoff.is_some() || source.is_some() {
                return Err("prepare exhaustion requires an exact producing delivery".into());
            }
            super::events::MONITOR_PREPARATION_EXHAUSTED.to_string()
        } else if let Some(handoff) = request.expected_handoff.as_deref() {
            let source = source.ok_or("answered rejection has no exact source Session")?;
            if prefs
                .autonomous_handoffs
                .iter()
                .find(|known| known.handoff_id == handoff.handoff_id)
                != Some(handoff)
                || handoff.issue_number != issue
                || handoff.session_id != source.id
                || handoff.state != crate::autonomous_handoff::AutonomousHandoffState::Resumed
                || !matches!(
                    handoff.delivery,
                    crate::autonomous_handoff::AutonomousHandoffDeliveryState::Pending
                )
                || handoff.delivered_at.is_some()
                || !super::continuation::session_matches_project_state(source, root)
            {
                return Err("answered rejection source changed".into());
            }
            if expected.is_none() {
                "autonomous answer launch facts changed before submit".to_string()
            } else {
                let grok_home =
                    gwt_core::usage::grok::grok_home_from_env(&environment, &source.worktree_path);
                let availability =
                    super::continuation::provider_conversation_availability_with_grok_home(
                        source,
                        grok_home.as_deref(),
                    );
                match availability {
                    super::continuation::ProviderConversationAvailability::Missing
                    | super::continuation::ProviderConversationAvailability::Foreign => {}
                    _ => {
                        return Err(
                            "answered rejection native-store failure is not confirmed".into()
                        )
                    }
                }
                "answered autonomous handoff native conversation is unavailable or foreign"
                    .to_string()
            }
        } else {
            if expected.is_none() {
                return Err("unbound answer rejection has no exact handoff".into());
            }
            if source.is_some() {
                return Err("unexpected source Session in provider rejection".into());
            }
            let profile = request
                .expected_profile
                .as_ref()
                .ok_or("provider rejection has no profile")?;
            if profile.runtime_target != gwt_agent::LaunchRuntimeTarget::Host {
                return Err("provider rejection cannot prove remote authentication".into());
            }
            let codex_home = environment
                .get("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(gwt_core::usage::codex::codex_home);
            let claude_home = environment
                .get("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .or_else(gwt_core::usage::claude::claude_home);
            if codex_home.as_ref().is_some_and(|home| !home.is_absolute())
                || claude_home.as_ref().is_some_and(|home| !home.is_absolute())
            {
                return Err("provider rejection credential home is unresolved".into());
            }
            let auth = crate::scheduler::provider_auth_state_now(
                &profile.agent_id,
                &crate::scheduler::ProviderAuthProbe {
                    codex_home: codex_home.as_deref(),
                    claude_home: claude_home.as_deref(),
                    openai_api_key: environment.get("OPENAI_API_KEY").map(String::as_str),
                    anthropic_api_key: environment.get("ANTHROPIC_API_KEY").map(String::as_str),
                },
            );
            if auth != crate::scheduler::ProviderAuthState::Unauthenticated {
                return Err("provider rejection authentication failure is not confirmed".into());
            }
            crate::scheduler::provider_unauthenticated_message(&profile.agent_id)
        };
        let claimed = if let Some(expected) = expected {
            let claim = super::installation::SchedulerLaunchClaimInput {
                project_root: root.into(),
                issue_number: issue,
                delivery_id: expected.delivery_id.clone(),
                materializer_window_id: id.into(),
                materializer_id: materializer_id.into(),
                materializer_pid: std::process::id(),
                fallback_timeout: super::installation::local_scheduler_fallback_projection_timeout(
                ),
                snapshot: Some(snapshot.clone()),
                snapshot_tabs: std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]),
            };
            if !claim.claim_or_reuse().map_err(|error| error.to_string())? {
                #[cfg(any(test, feature = "test-gh-guard"))]
                {
                    let mut observed = crate::SchedulerState::with_prefs(
                        crate::SchedulerConfig::default(),
                        prefs.clone(),
                    );
                    crate::scheduler_worker::bind_scheduler_source_repository(&mut observed, root);
                    let candidate = crate::issue_cache::issue_cache_root_for_repo_path(root)
                        .and_then(|cache| {
                            crate::scheduler_worker::load_cached_scheduler_candidate(&cache, issue)
                        });
                    let readiness = candidate.as_ref().map(|candidate| candidate.readiness);
                    if let Some(candidate) = candidate {
                        observed.record_candidate(candidate);
                    }
                    if let Some(birth) = crate::process::host_process_start_time(std::process::id())
                    {
                        observed.record_window_snapshot_from_host(
                            snapshot.clone(),
                            std::process::id(),
                            birth,
                            claim.snapshot_tabs.clone(),
                        );
                    } else {
                        observed.record_window_snapshot_for_tabs(
                            snapshot.clone(),
                            claim.snapshot_tabs.clone(),
                        );
                    }
                    let status = observed
                        .agent_status_at(&gwt_core::timestamp::UtcTimestamp::now().to_rfc3339());
                    let unissued = prefs
                        .pending_launch_deliveries
                        .iter()
                        .filter(|delivery| {
                            delivery.materializer_id.is_none()
                                && delivery.materialized_window_id.is_none()
                                && !prefs
                                    .launched_issues
                                    .iter()
                                    .any(|launched| launched.issue_number == delivery.issue_number)
                        })
                        .collect::<Vec<_>>();
                    return Err(format!("Monitor preflight rejection could not claim its exact delivery; source={:?}; readiness={readiness:?}; schedule={:?}; dependency={:?}; capacity={}; max={}; occupied={:?}; unissued={}; position={:?}; pane={}; snapshot_windows={}; live_claim_matches={}; local_preflight={}",
                    observed.launch_source_exclusion(issue), observed.agent_schedule_launch_exclusion(issue),
                    observed.launch_dependency_exclusion(issue), observed.has_capacity_for_monitor_spawn(issue, false),
                    observed.effective_max_active_agents(), status.occupied_slot_count, unissued.len(),
                    unissued.iter().position(|delivery| delivery.delivery_id == expected.delivery_id),
                    observed.has_monitor_pane_for_issue(issue), snapshot.windows.len(),
                    observed.live_claim_id(issue).as_deref() == Some(expected.claim_id.as_str()),
                    claim.test_preflight_claim(prefs.clone(), crate::process::host_process_start_time(std::process::id()))));
                }
                #[cfg(not(any(test, feature = "test-gh-guard")))]
                return Err(
                    "Monitor preflight rejection could not claim its exact delivery".into(),
                );
            }
            let claimed = crate::load_scheduler_prefs(&prefs_path)
                .map_err(|error| error.to_string())?
                .pending_launch_deliveries
                .into_iter()
                .find(|delivery| {
                    delivery.issue_number == issue
                        && delivery.delivery_id == expected.delivery_id
                        && delivery.claim_id == expected.claim_id
                        && delivery.materializer_id.as_deref() == Some(materializer_id)
                        && delivery.materializer_pid == Some(std::process::id())
                        && delivery.materializer_window_id.as_deref() == Some(id)
                })
                .ok_or("Monitor preflight claim readback changed")?;
            Some(claimed)
        } else {
            None
        };
        let mut launch = MonitorLaunch {
            root: root.into(),
            id: id.into(),
            incarnation: 0,
            session_id: source.map(|source| source.id.clone()).unwrap_or_default(),
            agent_id: source
                .map(|source| source.agent_id.command().to_string())
                .or_else(|| {
                    request
                        .expected_profile
                        .as_ref()
                        .map(|profile| profile.agent_id.clone())
                })
                .unwrap_or_default(),
            materializer_id: materializer_id.into(),
            current: current.clone(),
            source: None,
            feedback: LaunchFeedbackContext {
                client_id: "__issue_monitor__".into(),
                title: "Scheduler".into(),
                scheduler_issue_number: Some(issue),
                scheduler_delivery_id: expected.map(|expected| expected.delivery_id.clone()),
                scheduler_project_root: Some(root.into()),
                scheduler_session_mode: Some(if source.is_some() {
                    gwt_agent::SessionMode::Resume
                } else {
                    gwt_agent::SessionMode::Normal
                }),
                scheduler_autonomous_handoff: None,
                scheduler_autonomous_submit_started: false,
                scheduler_review_dispatch: false,
                pending_review_dispatch: None,
            },
        };
        launch.check_current()?;
        let mut answer_target = None;
        if let Some(source) = source {
            let prepared = if let Some(expected) = expected {
                prepare_scheduler_handoff_delivery(
                    &prefs_path,
                    issue,
                    source,
                    id,
                    Some(&expected.delivery_id),
                    materializer_id,
                    false,
                )?
            } else {
                let target = super::installation::autonomous_handoff_delivery_target_for_session(
                    source,
                    issue,
                    id,
                    None,
                    materializer_id,
                )?;
                let (_, prepared) = crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
                    let (head, pool) =
                        request.expected_profile_readset.as_ref().ok_or_else(|| {
                            std::io::Error::other(
                                "answer rejection lost its original profile readset",
                            )
                        })?;
                    if !current.load(Ordering::Acquire)
                        || !unbound(prefs)
                        || (prefs.launch_profile == *head && prefs.launch_profiles == *pool)
                        || prefs.autonomous_handoffs.iter().find(|handoff| {
                            request
                                .expected_handoff
                                .as_deref()
                                .is_some_and(|expected| handoff.handoff_id == expected.handoff_id)
                        }) != request.expected_handoff.as_deref()
                    {
                        return Err(std::io::Error::other(
                            "answer rejection source or admission changed before write-ahead",
                        ));
                    }
                    let mut monitor = crate::SchedulerState::with_prefs(
                        crate::SchedulerConfig::default(),
                        prefs.clone(),
                    );
                    let prepared = monitor.prepare_autonomous_handoff_delivery(
                        issue,
                        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                    );
                    *prefs = monitor.prefs();
                    Ok(prepared)
                })
                .map_err(|error| error.to_string())?;
                answer_target = Some(target);
                prepared
            };
            let Some(crate::AutonomousHandoffDeliveryPreparation::Ready(attempt)) = prepared else {
                return Err("answered rejection write-ahead is not available".into());
            };
            if let Some(target) = answer_target.as_ref() {
                if !crate::bind_autonomous_handoff_delivery_target_from_prefs(
                    &prefs_path,
                    &attempt.handoff_id,
                    &attempt.session_id,
                    attempt.attempt,
                    target,
                )
                .map_err(|error| error.to_string())?
                {
                    return Err("answered rejection exact target bind remains unconfirmed".into());
                }
            }
            launch.feedback.scheduler_autonomous_handoff = Some(attempt);
        }
        launch.check_current()?;
        #[cfg(any(test, feature = "test-gh-guard"))]
        if let Some((checkpoint, issuer)) = checkpoint.as_ref().filter(|(checkpoint, _)| {
            checkpoint.stage == super::test_support::OwnerLaunchStage::PreparedBeforeMailbox
        }) {
            checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                id: id.into(),
                incarnation: 0,
                operation_id: request.operation_id.clone(),
                session_id: source.map(|source| source.id.clone()),
                current: current.clone(),
                session: source.cloned(),
                pty: None,
                issuer: issuer.clone(),
                grant: None,
                pending_continue_work: None,
                pending_fresh_execution: None,
            });
        }
        // This function has no process/PTY/input call. The real owner claim
        // and, for answers, its exact write-ahead fence are the only effects.
        if !launch.commit_unspawned_failure(&detail, true, answer_target.as_ref())? {
            return Err("Monitor preflight failure settlement remains unconfirmed".into());
        }
        let after = crate::load_scheduler_prefs(&prefs_path).map_err(|error| error.to_string())?;
        if after
            .pending_launch_deliveries
            .iter()
            .any(|delivery| delivery.issue_number == issue)
            // A refusal that only makes the Issue wait leaves a retry instead.
            || (source.is_none()
                && !after
                    .failed_issues
                    .iter()
                    .any(|failed| failed.issue_number == issue && failed.message == detail)
                && !after.autonomous_records.iter().any(|record| {
                    record.issue_number == issue
                        && record.retry_not_before.is_some()
                        && record.last_failure_message.as_deref() == Some(detail.as_str())
                }))
        {
            return Err("Monitor preflight failure readback changed".into());
        }
        Ok(
            json!({"operation_id":request.operation_id,"claimed_delivery":claimed,
            "no_pty":true,"no_submit":true,"settled":true,"message":detail,
            "handoff_retry":source.is_some(),"answer_target":answer_target}),
        )
    };
    if let Some(expected_source) = request.expected_session.as_deref() {
        gwt_agent::with_session_lease(&sessions, &expected_source.id, |source| {
            if serde_json::to_value(source).map_err(std::io::Error::other)?
                != serde_json::to_value(expected_source).map_err(std::io::Error::other)?
            {
                return Err(std::io::Error::other("preflight rejection Session changed"));
            }
            settle(Some(source)).map_err(std::io::Error::other)
        })
        .map_err(|error| error.to_string())
    } else {
        settle(None)
    }
}

impl MonitorLaunch {
    fn issue(&self) -> Result<u64, String> {
        self.feedback
            .scheduler_launch_binding_issue_number()
            .ok_or_else(|| "owner launch has no Monitor Issue".into())
    }

    fn check_current(&self) -> Result<(), String> {
        if self.current.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err("Monitor launch incarnation is no longer current".into())
        }
    }

    /// The registry commit is the owner's barrier; GUI layout persistence is
    /// never allowed to authorize a materialized Session.
    pub fn commit_launch(
        &self,
        ready: bool,
    ) -> Result<Option<SchedulerAgentFailureSource>, String> {
        self.check_current()?;
        let issue = self.issue()?;
        let launch_span = tracing::info_span!(target: "gwt.launch.timing", "issue_monitor_publication",
            issue_number = issue, delivery_id = self.feedback.scheduler_delivery_id.as_deref().unwrap_or("none"),
            window_id = %self.id);
        let _launch_span = launch_span.enter();
        let phase = super::launch::LaunchPhaseTimer::start(if ready {
            "window_publish_ack"
        } else {
            "window_publish"
        });
        let before = self.read_monitor()?;
        let before_prefs = before.prefs();
        // OFF revokes existing reservations, not the materialized owner. Auto
        // may already be OFF while a valid manual reservation awaits its ACK.
        if !before_prefs.enabled && !before.launch_identity(issue).active {
            self.check_current()?;
            return Ok(None);
        }
        if ready {
            if let Some(source) = self.confirmed_source(&before) {
                phase.finish();
                return Ok(Some(source));
            }
        }
        if self.feedback.scheduler_autonomous_submit_started
            && before.live_claim_id(issue).is_none()
            && before.pending_launch_delivery_id(issue).is_none()
            && before.launched_window_id(issue).is_none()
            && before.conflicting_launch_window_owner(issue, &self.id).is_none()
            && self.feedback.scheduler_autonomous_handoff.as_ref().is_some_and(|attempt| {
                attempt.issue_number == issue
                    && before.prefs().autonomous_handoffs.iter().any(|handoff| {
                        handoff.handoff_id == attempt.handoff_id
                            && handoff.session_id == attempt.session_id
                            && handoff.issue_number == issue
                            && handoff.state == crate::autonomous_handoff::AutonomousHandoffState::AwaitingHuman
                            && handoff.delivered_at.is_none()
                            && matches!(&handoff.delivery,
                                crate::autonomous_handoff::AutonomousHandoffDeliveryState::Ambiguous {
                                    attempt: number, prompt_sha256, ..
                                } if *number == attempt.attempt && prompt_sha256 == &attempt.prompt_sha256)
                    })
            })
        {
            // An exact parked answer is settled without an ACK. Its missing
            // delivery is not expiry authority over the existing live holder.
            self.check_current()?;
            return Ok(None);
        }
        let expected_claim = before.live_claim_id(issue);
        if let Some(delivery) = self.feedback.scheduler_delivery_id.as_deref() {
            let committed = self.launch_markers_still_committed(&before_prefs, issue, delivery)?;
            let stages: &[bool] = if committed { &[] } else { &[false, true] };
            for &durable in stages {
                if durable {
                    self.verify_launch_registry()?;
                }
                self.check_current()?;
                let key = if durable {
                    "launch_delivery_workspace_durable"
                } else {
                    "launch_delivery_materialized"
                };
                let publication = publish(
                    &self.root,
                    json!({key: {
                        "issue_number":issue, "delivery_id":delivery,
                        "materializer_id":self.materializer_id, "materializer_window_id":self.id,
                    }}),
                );
                let publication = match publication {
                    Err(error) if error.allows_local_fallback() => {
                        super::installation::try_commit_local_scheduler_control_with_timeout(
                            &self.root,
                            super::installation::local_scheduler_fallback_projection_timeout(),
                            |monitor| {
                                if !self.current.load(Ordering::Acquire)
                                    || !self.owns_pending_delivery(monitor)
                                    || monitor.live_claim_id(issue) != expected_claim
                                    || !monitor.prefs().pending_launch_deliveries.iter().any(|pending| {
                                        pending.issue_number == issue
                                            && pending.delivery_id == delivery
                                            && Some(pending.claim_id.as_str()) == expected_claim.as_deref()
                                    })
                                {
                                    return Err(std::io::Error::other(
                                        "Monitor materialization no longer matches this owner claim",
                                    ));
                                }
                                let committed = if durable {
                                    monitor.mark_launch_delivery_workspace_durable(
                                        issue, delivery, &self.materializer_id, &self.id,
                                    )
                                } else {
                                    monitor.mark_launch_delivery_materialized(
                                        issue, delivery, &self.materializer_id, &self.id,
                                    )
                                };
                                committed.then_some(()).ok_or_else(|| std::io::Error::other(
                                    "Monitor materialization no longer matches this owner",
                                ))
                            },
                        )
                        .map(|_| ())
                    }
                    result => result,
                };
                if !super::installation::scheduler_delivery_marker_result(
                    &self.root,
                    issue,
                    delivery,
                    &self.materializer_id,
                    &self.id,
                    durable,
                    publication,
                )
                .map_err(|error| error.to_string())?
                {
                    return Err("Monitor materialization no longer matches this owner".into());
                }
            }
        }
        if !ready {
            phase.finish();
            return Ok(None);
        }
        self.check_current()?;
        let mut launched = json!({"issue_number":issue,"window_id":self.id});
        if let Some(delivery) = &self.feedback.scheduler_delivery_id {
            launched["delivery_id"] = json!(delivery);
        }
        let publication = publish(&self.root, json!({"launched":launched}));
        let publication =
            match (self.feedback.scheduler_delivery_id.as_deref(), publication) {
                (Some(delivery), Err(error)) if error.allows_local_fallback() => {
                    super::installation::try_commit_local_scheduler_control_with_timeout(
                        &self.root,
                        super::installation::local_scheduler_fallback_projection_timeout(),
                        |monitor| {
                            if !self.current.load(Ordering::Acquire)
                                || !self.owns_pending_delivery(monitor)
                                || monitor.live_claim_id(issue) != expected_claim
                                || !monitor.prefs().pending_launch_deliveries.iter().any(
                                    |pending| {
                                        pending.issue_number == issue
                                            && pending.delivery_id == delivery
                                            && Some(pending.claim_id.as_str())
                                                == expected_claim.as_deref()
                                    },
                                )
                            {
                                return Err(std::io::Error::other(
                                    "Monitor ACK no longer matches this owner claim",
                                ));
                            }
                            monitor
                                .complete_active_launch_delivery(issue, &self.id, Some(delivery))
                                .then_some(())
                                .ok_or_else(|| {
                                    std::io::Error::other(
                                        "Monitor launch ACK no longer matches this owner",
                                    )
                                })
                        },
                    )
                    .map(|_| ())
                }
                (_, result) => result,
            };
        if let Some(delivery) = self.feedback.scheduler_delivery_id.as_deref() {
            super::installation::reconcile_delivery_ack_result(
                &self.root,
                issue,
                &self.id,
                delivery,
                publication
                    .map(|_| Some(super::installation::LaunchDeliveryAckResult::default()))
                    .map_err(|error| (error, "launch-succeeded")),
            )
            .map_err(|(error, _)| error.to_string())?
            .ok_or("Monitor launch ACK is unconfirmed")?;
        } else if let Err(error) = publication {
            let monitor = self.read_monitor()?;
            if monitor.launched_window_issue(&self.id) != Some(issue)
                || monitor.live_claim_id(issue) != expected_claim
            {
                return Err(error.to_string());
            }
        }
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&self.root))
                .map_err(|error| error.to_string())?;
        let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        let source = SchedulerAgentFailureSource::Bound {
            issue_number: issue,
            identity: monitor.launch_identity(issue),
        };
        if !source.matches(&monitor, &self.id) || monitor.live_claim_id(issue) != expected_claim {
            return Err("Monitor ACK did not bind the exact owner pane".into());
        }
        phase.finish();
        Ok(Some(source))
    }

    pub fn heartbeat(&self, at: Option<&str>, source_event: Option<&str>) -> Result<(), String> {
        self.check_current()?;
        publish(&self.root,json!({"heartbeat":{
            "issue_number":self.issue()?, "at":at.map(str::to_string).unwrap_or_else(|| gwt_core::timestamp::UtcTimestamp::now().to_rfc3339()),
            "agent_id":self.agent_id, "source_event":source_event,
        }})).map_err(|error| error.to_string())
    }

    pub fn failure(
        &self,
        detail: &str,
        failure: Option<&crate::SchedulerFailure>,
        terminal: bool,
    ) -> Result<(), String> {
        if !terminal {
            self.check_current()?;
        }
        let payload = if let Some(source) = &self.source {
            super::runtime_events::scheduler_agent_failed_from_launch_payload(
                &self.id, detail, source, failure,
            )
        } else {
            let mut payload = super::runtime_events::scheduler_launch_failed_payload(
                self.issue()?,
                detail,
                self.feedback.scheduler_delivery_id.as_deref(),
                Some(&self.materializer_id),
                self.feedback
                    .scheduler_session_mode
                    .unwrap_or(gwt_agent::SessionMode::Normal),
            );
            if let Some(failure) = failure {
                payload["launch_failed"]["failure"] = json!(failure);
            }
            payload
        };
        publish(&self.root, payload).map_err(|error| error.to_string())
    }

    /// Retire an exited diagnostic only after this exact launch's failure
    /// committed an automatic retry. Publishing alone is not a close receipt.
    pub(crate) fn terminal_failure_retry(
        &self,
        detail: &str,
        failure: Option<&crate::SchedulerFailure>,
    ) -> Result<Option<u64>, String> {
        let before = self.read_monitor();
        let publication = self.failure(detail, failure, true);
        let before = before?;
        let exact_source = self
            .source
            .as_ref()
            .is_some_and(|source| source.matches(&before, &self.id));
        let previous_version = before.prefs().failure_release_version;
        let after = self.read_monitor()?;
        let issue = self.issue()?;
        if exact_source
            && automatic_retry_committed(&after.prefs(), issue, previous_version, detail)
        {
            return Ok(Some(issue));
        }
        publication.map(|()| None)
    }

    /// A failed worker has proved that no physical candidate remains. Only
    /// its actual pending delivery or exact unbound answer target can settle admission.
    pub(crate) fn commit_unspawned_failure(
        &self,
        detail: &str,
        retryable: bool,
        no_delivery_target: Option<&crate::autonomous_handoff::AutonomousHandoffDeliveryTarget>,
    ) -> Result<bool, String> {
        let message = launch_failure_message(detail);
        let detail = message.as_str();
        let before = self.read_monitor()?;
        if let Some(source) = self.source.as_ref() {
            if !source.matches(&before, &self.id) {
                return Ok(false);
            }
            let publication = self.failure(detail, None, true);
            let after = self.read_monitor()?;
            if source.matches(&after, &self.id) {
                return Err(publication
                    .err()
                    .unwrap_or_else(|| "restored Monitor failure is unconfirmed".into()));
            }
            self.closed(None, false)?;
            return Ok(after
                .conflicting_launch_window_owner(self.issue()?, &self.id)
                .is_none());
        }
        if self.feedback.scheduler_delivery_id.is_some() && !self.owns_pending_delivery(&before) {
            return Ok(false);
        }
        if let Some(attempt) = self.feedback.scheduler_autonomous_handoff.as_ref() {
            let issue = self.issue()?;
            let prefs_path = crate::scheduler_prefs_path_for_repo_path(&self.root);
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
            let (_, committed) = crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
                // Zero identifies the no-pane preflight rejection. Captured
                // failed runtimes may compensate after their writer is revoked.
                if self.incarnation == 0 {
                    self.check_current().map_err(std::io::Error::other)?;
                }
                let mut monitor = crate::SchedulerState::with_prefs(
                    crate::SchedulerConfig::default(), prefs.clone(),
                );
                let owns_admission = if self.feedback.scheduler_delivery_id.is_some() {
                    self.owns_pending_delivery(&monitor)
                } else {
                    let identity = monitor.launch_identity(issue);
                    no_delivery_target.is_some_and(|target| {
                        target.gwt_session_id == self.session_id
                            && target.window_id == self.id
                            && target.materializer_id == self.materializer_id
                            && target.materializer_pid == std::process::id()
                            && target.materializer_started_at != 0
                            && crate::process::host_process_start_time(target.materializer_pid)
                                == Some(target.materializer_started_at)
                            && target.issue_number == issue
                            && attempt.issue_number == issue
                            && target.delivery_id.is_none()
                            && crate::launch_runtime::same_worktree_path(
                                Path::new(&target.project_state_root), &self.root,
                            )
                    }) && !identity.active && identity.claim_id.is_none()
                        && identity.delivery_id.is_none() && identity.window_id.is_none()
                        && !prefs.pending_launch_deliveries.iter()
                            .any(|pending| pending.issue_number == issue)
                        && monitor.conflicting_launch_window_owner(issue, &self.id).is_none()
                };
                let exact_attempt = prefs.autonomous_handoffs.iter().any(|handoff| {
                    handoff.handoff_id == attempt.handoff_id
                        && handoff.session_id == attempt.session_id
                        && handoff.issue_number == attempt.issue_number
                        && matches!(&handoff.delivery,
                            crate::autonomous_handoff::AutonomousHandoffDeliveryState::Attempting {
                                attempt: number, prompt_sha256, materializer_pid,
                                materializer_started_at, target, ..
                            } if *number == attempt.attempt && prompt_sha256 == &attempt.prompt_sha256
                                && *materializer_pid == std::process::id()
                                && crate::process::host_process_start_time(*materializer_pid) == Some(*materializer_started_at)
                                && if self.feedback.scheduler_delivery_id.is_some() {
                                    target.as_ref().is_none_or(|target| {
                                        target.gwt_session_id == self.session_id
                                            && target.window_id == self.id
                                            && target.materializer_id == self.materializer_id
                                            && target.delivery_id == self.feedback.scheduler_delivery_id
                                    })
                                } else {
                                    handoff.state == crate::autonomous_handoff::AutonomousHandoffState::Resumed
                                        && handoff.delivered_at.is_none()
                                        && target.as_deref().zip(no_delivery_target)
                                            .is_some_and(|(target, expected)| {
                                                target == expected && handoff.provider == target.provider
                                            })
                                })
                });
                if !owns_admission || !exact_attempt {
                    return Ok(false);
                }
                let committed = if self.feedback.scheduler_autonomous_submit_started {
                    monitor.mark_autonomous_handoff_delivery_ambiguous(
                        &attempt.handoff_id, &attempt.session_id, attempt.attempt, detail, &now,
                    );
                    // A reaped child does not prove that its answer was never submitted.
                    false
                } else {
                    !matches!(monitor.record_autonomous_handoff_delivery_failure(
                        &attempt.handoff_id, &attempt.session_id, attempt.attempt, detail, &now,
                    ), crate::AutonomousHandoffDeliveryFailureOutcome::Rejected)
                };
                *prefs = monitor.prefs();
                Ok(committed)
            }).map_err(|error| error.to_string())?;
            let after = self.read_monitor()?;
            return Ok(committed && !self.owns_pending_delivery(&after)
                && after.prefs().autonomous_handoffs.iter().any(|handoff| {
                    handoff.handoff_id == attempt.handoff_id
                        && handoff.session_id == attempt.session_id
                        && (self.feedback.scheduler_delivery_id.is_some()
                            || handoff.issue_number == issue && handoff.delivered_at.is_none())
                        && matches!(handoff.delivery,
                            crate::autonomous_handoff::AutonomousHandoffDeliveryState::RetryBackoff { attempt: number, .. }
                            | crate::autonomous_handoff::AutonomousHandoffDeliveryState::Exhausted { attempt: number, .. }
                            if number == attempt.attempt)
                }));
        }
        if !self.owns_pending_delivery(&before) {
            return Ok(false);
        }
        let payload = super::runtime_events::scheduler_launch_failed_payload_with_retryability(
            self.issue()?,
            detail,
            self.feedback.scheduler_delivery_id.as_deref(),
            Some(&self.materializer_id),
            self.feedback
                .scheduler_session_mode
                .unwrap_or(gwt_agent::SessionMode::Normal),
            retryable,
        );
        let publication = publish(&self.root, payload);
        let after = self.read_monitor()?;
        if self.owns_pending_delivery(&after) {
            return Err(publication
                .err()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "unspawned Monitor failure is unconfirmed".into()));
        }
        Ok(after
            .conflicting_launch_window_owner(self.issue()?, &self.id)
            .is_none())
    }

    pub(crate) fn expired_delivery(&self) -> Result<bool, String> {
        let Some(delivery) = self.feedback.scheduler_delivery_id.as_deref() else {
            return Ok(false);
        };
        let monitor = self.read_monitor()?;
        let issue = self.issue()?;
        Ok(monitor.prefs().enabled
            && self.confirmed_source(&monitor).is_none()
            && !monitor
                .prefs()
                .pending_launch_deliveries
                .iter()
                .any(|pending| pending.issue_number == issue && pending.delivery_id == delivery)
            && monitor
                .conflicting_launch_window_owner(issue, &self.id)
                .is_none())
    }

    pub(crate) fn commit_startup_failure(&self, detail: &str) -> Result<bool, String> {
        let before = self.read_monitor()?;
        let source_matches = self
            .source
            .as_ref()
            .is_some_and(|source| source.matches(&before, &self.id));
        if !source_matches && !self.owns_pending_delivery(&before) {
            return Ok(false);
        }
        let publication = self.failure(detail, None, true);
        let after = self.read_monitor()?;
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.matches(&after, &self.id))
            || self.owns_pending_delivery(&after)
        {
            return Err(publication
                .err()
                .unwrap_or_else(|| "Monitor startup failure is unconfirmed".into()));
        }
        Ok(after
            .conflicting_launch_window_owner(self.issue()?, &self.id)
            .is_none())
    }

    fn launch_markers_still_committed(
        &self,
        before: &crate::SchedulerPrefs,
        issue: u64,
        delivery: &str,
    ) -> Result<bool, String> {
        let matches = |prefs: &crate::SchedulerPrefs| {
            super::installation::scheduler_delivery_marker_matches(
                prefs,
                issue,
                delivery,
                &self.materializer_id,
                &self.id,
                true,
            )
        };
        if !matches(before) {
            return Ok(false);
        }
        // A replay of both durable stages is already complete. Recheck the
        // exact Session barrier and current ownership before reusing it.
        self.verify_launch_registry()?;
        self.check_current()?;
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&self.root);
        let committed = crate::load_scheduler_prefs(&prefs_path).is_ok_and(|prefs| matches(&prefs));
        self.check_current()?;
        Ok(committed)
    }

    fn verify_launch_registry(&self) -> Result<(), String> {
        let registry = crate::persistence::load_workspace_state(
            &crate::persistence::workspace_state_path(&self.root),
        )
        .map_err(|error| error.to_string())?;
        let raw = self
            .id
            .split_once("::")
            .map(|(_, raw)| raw)
            .ok_or("invalid owner pane ID")?;
        if !registry
            .windows
            .iter()
            .any(|row| row.id == raw && row.session_id.as_deref() == Some(&self.session_id))
        {
            return Err("owner launch registry commit does not contain its exact Session".into());
        }
        Ok(())
    }

    fn read_monitor(&self) -> Result<crate::SchedulerState, String> {
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&self.root))
                .map_err(|error| format!("Monitor owner readback failed: {error}"))?;
        Ok(crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            prefs,
        ))
    }

    /// Whether the queue still waits for this launch. An unreadable queue
    /// counts as waiting, because the next read may answer.
    pub(crate) fn still_owns_delivery(&self) -> bool {
        self.read_monitor()
            .map_or(true, |monitor| self.owns_pending_delivery(&monitor))
    }

    fn owns_pending_delivery(&self, monitor: &crate::SchedulerState) -> bool {
        monitor
            .prefs()
            .pending_launch_deliveries
            .iter()
            .any(|pending| {
                Some(pending.issue_number) == self.feedback.scheduler_launch_binding_issue_number()
                    && Some(pending.delivery_id.as_str())
                        == self.feedback.scheduler_delivery_id.as_deref()
                    && pending.materializer_id.as_deref() == Some(self.materializer_id.as_str())
                    && pending.materializer_pid == Some(std::process::id())
                    && pending.materializer_window_id.as_deref() == Some(self.id.as_str())
            })
    }

    fn confirmed_source(
        &self,
        monitor: &crate::SchedulerState,
    ) -> Option<SchedulerAgentFailureSource> {
        let issue = self.feedback.scheduler_launch_binding_issue_number()?;
        let delivery = self.feedback.scheduler_delivery_id.as_deref()?;
        let prefs = monitor.prefs();
        let confirmation = prefs.launch_confirmations.get(&issue)?;
        let identity = monitor.launch_identity(issue);
        (confirmation.window_id == self.id
            && confirmation.delivery_id.as_deref() == Some(delivery)
            && confirmation.claim_id == identity.claim_id
            && identity.delivery_id.as_deref() == Some(delivery)
            && identity.window_id.as_deref() == Some(self.id.as_str())
            && identity.active)
            .then_some(SchedulerAgentFailureSource::Bound {
                issue_number: issue,
                identity,
            })
    }

    /// The scheduler gave the task of this window up: a person or the PM
    /// stopped it, or it goes on in another window. Turning the project off
    /// alone leaves its windows at work, and keeps what binds them.
    pub fn is_over(&self) -> Result<bool, String> {
        let Some(SchedulerAgentFailureSource::Bound { issue_number, .. }) = self.source else {
            return Ok(false);
        };
        let monitor = self.read_monitor()?;
        if monitor.launch_identity(issue_number).active {
            return Ok(monitor.launched_window_issue(&self.id) != Some(issue_number));
        }
        Ok(monitor.prefs().launch_bindings.get(&self.id) != Some(&issue_number))
    }

    /// Session/tree cleanup has already committed. Settle only this owner's
    /// captured source; a lost reply is resolved by a fresh exact readback.
    pub fn closed(
        &self,
        terminal_failure: Option<&(String, Option<crate::SchedulerFailure>)>,
        restart_account_dialog: bool,
    ) -> Result<(), String> {
        let mut monitor = self.read_monitor()?;
        let mut source = self
            .source
            .clone()
            .or_else(|| self.confirmed_source(&monitor));
        if source.is_none() && self.owns_pending_delivery(&monitor) {
            // Before ACK there is no bound window generation. The actual
            // materializer/delivery tuple is the authority for LaunchFailed.
            let detail = terminal_failure
                .map(|(detail, _)| detail.as_str())
                .unwrap_or("Agent window closed before Monitor launch acknowledgement");
            let payload = json!({"launch_failed": {
                "issue_number": self.issue()?, "message": detail,
                "delivery_id": self.feedback.scheduler_delivery_id,
                "materializer_id": self.materializer_id,
            }});
            let publication = publish(&self.root, payload);
            monitor = self.read_monitor()?;
            if self.owns_pending_delivery(&monitor) {
                return Err(publication
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "Monitor pre-ACK close is unconfirmed".into()));
            }
            // An ACK already admitted before the close may have won the race.
            source = self.confirmed_source(&monitor);
        }
        let Some(source @ SchedulerAgentFailureSource::Bound { .. }) = source else {
            return Ok(());
        };
        if restart_account_dialog && monitor.prefs().enabled {
            if requeue_account_dialog(&self.root, &self.id, &source)? {
                // The queue is durable. A missed wake can wait for the regular scan.
                if let Err(error) = publish(&self.root, json!({"scan_now": {}})) {
                    tracing::warn!(%error, "Claude recovery queued, Monitor wake failed");
                }
            }
            return Ok(());
        }
        if let Some((detail, failure)) = terminal_failure {
            if source.matches(&monitor, &self.id) {
                let publication = publish(
                    &self.root,
                    super::runtime_events::scheduler_agent_failed_from_launch_payload(
                        &self.id,
                        detail,
                        &source,
                        failure.as_ref(),
                    ),
                );
                monitor = self.read_monitor()?;
                if let Err(error) = publication {
                    if source.matches(&monitor, &self.id) {
                        return Err(error.to_string());
                    }
                }
            }
        }
        let classification = terminal_failure
            .and_then(|(_, failure)| match failure {
                Some(crate::SchedulerFailure::Termination { classification }) => {
                    Some(*classification)
                }
                _ => None,
            })
            .unwrap_or(crate::SchedulerFailureClass::Unknown);
        let publication = publish(
            &self.root,
            json!({"window_closed_from_launch":{
                "window_id":self.id, "source":source, "classification":classification,
            }}),
        );
        let publication = match publication {
            Err(error) if error.allows_local_fallback() => {
                super::installation::try_commit_local_scheduler_control_with_timeout(
                    &self.root,
                    super::installation::local_scheduler_fallback_projection_timeout(),
                    |monitor| {
                        // The caller already reaped and finalized this exact runtime.
                        // A newer same-id launch must remain an inert CAS miss.
                        if !source.matches(monitor, &self.id) {
                            return Err(std::io::Error::other(
                                "Monitor close source changed before local settlement",
                            ));
                        }
                        let issue = self.issue().map_err(std::io::Error::other)?;
                        let target = crate::SchedulerStopTarget {
                            issue_number: issue,
                            claim_id: monitor.live_claim_id(issue),
                            delivery_id: monitor.pending_launch_delivery_id(issue),
                            window_id: Some(self.id.clone()),
                        };
                        monitor
                            .requeue_exact_window_classified(&target, classification)
                            .map(|_| ())
                            .ok_or_else(|| {
                                std::io::Error::other(
                                    "Monitor close no longer matches its exact launch",
                                )
                            })
                    },
                )
                .map(|_| ())
            }
            result => result,
        };
        let monitor = self.read_monitor()?;
        if source.matches(&monitor, &self.id) {
            return Err(publication
                .err()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "Monitor window close is unconfirmed".into()));
        }
        Ok(())
    }
}

fn automatic_retry_committed(
    prefs: &crate::SchedulerPrefs,
    issue: u64,
    previous_version: u64,
    detail: &str,
) -> bool {
    prefs.autonomous_mode
        && prefs.autonomous_records.iter().any(|record| {
            record.issue_number == issue && record.phase != crate::AutonomousPhase::NeedsHuman
        })
        && prefs.requeue_audit.iter().any(|release| {
            release.issue_number == issue
                && release.release_version > previous_version
                && !release.operator_requested
                && release.reason == detail
                && release.retry_record.is_some()
        })
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    #[test]
    fn replay_reuses_only_current_registry_and_both_exact_delivery_markers() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let launch = MonitorLaunch {
            root,
            id: "tab::pane".into(),
            incarnation: 1,
            session_id: "session".into(),
            agent_id: "codex".into(),
            materializer_id: "owner".into(),
            feedback: LaunchFeedbackContext {
                client_id: "__issue_monitor__".into(),
                title: "Issue 42".into(),
                scheduler_issue_number: Some(42),
                scheduler_delivery_id: Some("delivery".into()),
                scheduler_project_root: None,
                scheduler_session_mode: None,
                scheduler_autonomous_handoff: None,
                scheduler_autonomous_submit_started: false,
                scheduler_review_dispatch: false,
                pending_review_dispatch: None,
            },
            current: Arc::new(AtomicBool::new(true)),
            source: None,
        };
        let mut prefs = crate::SchedulerPrefs {
            enabled: true,
            ..Default::default()
        };
        prefs.pending_launch_deliveries.push(
            serde_json::from_value(json!({
                "issue_number": 42,
                "delivery_id": "delivery",
                "branch_name": "work/issue-42",
                "linked_issue_kind": "issue",
                "claim_id": "claim",
                "materializer_id": "owner",
                "materializer_pid": std::process::id(),
                "materializer_window_id": "tab::pane",
                "materialized_window_id": "tab::pane",
                "workspace_durable_window_id": "tab::pane",
                "created_at": "2026-12-03T12:00:00Z"
            }))
            .unwrap(),
        );
        let workspace_path = crate::persistence::workspace_state_path(&launch.root);
        let mut workspace: crate::persistence::PersistedWindowRegistry =
            serde_json::from_value(json!({"next_z_index": 1, "windows": [{
                "id": "pane", "title": "Issue 42", "preset": "agent",
                "z_index": 0, "status": "stopped", "session_id": "session",
            }]}))
            .unwrap();
        crate::persistence::save_workspace_state(&workspace_path, &workspace).unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&launch.root);
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let before = prefs.clone();

        assert!(launch
            .launch_markers_still_committed(&before, 42, "delivery")
            .unwrap());

        // The ready=false replay uses the existing receipts without sending
        // the owner any new stage controls.
        assert!(launch.commit_launch(false).unwrap().is_none());

        // No fresh marker under this owner: the normal two-stage path must run.
        prefs.pending_launch_deliveries[0].workspace_durable_window_id = None;
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(!launch
            .launch_markers_still_committed(&before, 42, "delivery")
            .unwrap());
        assert!(!launch
            .launch_markers_still_committed(&before, 42, "replacement")
            .unwrap());

        crate::save_scheduler_prefs(&prefs_path, &before).unwrap();
        workspace.windows[0].session_id = Some("different-session".into());
        crate::persistence::save_workspace_state(&workspace_path, &workspace).unwrap();
        assert!(launch
            .launch_markers_still_committed(&before, 42, "delivery")
            .is_err());
    }

    #[test]
    fn terminal_retry_close_requires_a_new_matching_automatic_audit() {
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                autonomous_mode: true,
                ..Default::default()
            },
        );
        let detail = "Process exited with status 1";
        monitor.record_autonomous_failure(4131, detail, "2026-11-11T02:16:12Z");
        let mut prefs = monitor.prefs();
        assert!(automatic_retry_committed(&prefs, 4131, 0, detail));
        assert!(!automatic_retry_committed(&prefs, 4131, 1, detail));
        assert!(!automatic_retry_committed(
            &prefs,
            4131,
            0,
            "another failure"
        ));
        prefs.requeue_audit[0].operator_requested = true;
        assert!(!automatic_retry_committed(&prefs, 4131, 0, detail));
        prefs.requeue_audit[0].operator_requested = false;
        prefs.autonomous_records[0].phase = crate::AutonomousPhase::NeedsHuman;
        assert!(!automatic_retry_committed(&prefs, 4131, 0, detail));
    }
}

const MONITOR_STARTUP_TIMEOUT_PREFIX: &str = "Issues startup timed out after ";

#[cfg(test)]
mod startup_diagnosis_tests {
    use super::monitor_startup_failure_detail;

    #[test]
    fn grok_unsubmitted_composer_and_hook_rejection_are_distinct() {
        let composer = monitor_startup_failure_detail(
            7183,
            Some("Grok Build\n╭────────────────────╮\n  ❯ $gwt-execute #7183\n╰────────────────────╯\nShift+Tab mode"),
        );
        assert!(
            composer.contains("initial prompt was not submitted"),
            "{composer}"
        );
        let rejected = monitor_startup_failure_detail(
            7183,
            Some("Grok Build\nUserPromptSubmit hook blocked: project policy denied this prompt\n│ ❯ │"),
        );
        assert!(
            rejected.contains("initial prompt rejected by hook"),
            "{rejected}"
        );
        assert!(rejected.contains("project policy denied this prompt"));
    }

    /// Issue #7465: a failed managed hook means gwt can never observe the
    /// initial prompt, so the diagnosis names the hook failure and is
    /// reported without waiting for the 180s timeout.
    #[test]
    fn issue_7465_grok_managed_hook_failure_is_an_immediate_startup_failure() {
        let screen = "Grok Build\n♦ pre_tool_use hook (project/settings.local) failed, ignored: exit code 1: ParserError: ;\n│ ❯ │";
        assert!(super::startup_hook_failure_line(screen).is_some());
        let detail = monitor_startup_failure_detail(7465, Some(screen));
        assert!(
            detail.starts_with("Issues startup failed: managed hook failed"),
            "{detail}"
        );
        assert!(detail.contains("ParserError"), "{detail}");
        assert!(gwt_agent::is_transient_launch_failure(&detail), "{detail}");
        // A policy denial is the hook working, not failing.
        assert!(super::startup_hook_failure_line(
            "PreToolUse:Bash hook error: Agent Workspace identity is required"
        )
        .is_none());
    }

    #[test]
    fn grok_startup_reports_authentication_and_confirmation_evidence() {
        let auth =
            monitor_startup_failure_detail(7183, Some("Sign in to Grok\nEnter your API key"));
        assert!(auth.contains("authentication required"), "{auth}");
        let confirmation = monitor_startup_failure_detail(
            7183,
            Some("Do you trust the contents of this directory?\nYes, proceed\nNo, quit"),
        );
        assert!(
            confirmation.contains("confirmation required"),
            "{confirmation}"
        );
    }

    #[test]
    fn ordinary_banner_and_codex_diagnostics_keep_their_meaning() {
        let banner = monitor_startup_failure_detail(
            7183,
            Some("Grok Build\nRead Terms and Privacy Policy.\n│ ❯ │"),
        );
        assert!(!banner.contains("confirmation required"), "{banner}");
        assert!(banner.contains("no initial prompt submission or tool activity"));
        let history = monitor_startup_failure_detail(
            7183,
            Some("❯ $gwt-execute #7183\nPreToolUse hook denied: tool not allowed\n╭────╮\n  ❯\n╰────╯"),
        );
        assert!(
            history.contains("no initial prompt submission or tool activity"),
            "{history}"
        );
        let codex = monitor_startup_failure_detail(
            7183,
            Some("› $gwt-execute #7183\nError: startup failed"),
        );
        assert!(codex.contains("initial prompt was not submitted"));
        assert!(codex.contains("last output: Error: startup failed"));
    }
}

/// A provider line reporting that a configured hook itself failed to run, as
/// Grok prints it (`pre_tool_use hook (project/settings.local) failed,
/// ignored: exit code 1: ...`). Policy denials are the hook working and do
/// not match.
pub(crate) fn startup_hook_failure_line(screen: &str) -> Option<&str> {
    screen.lines().rev().find(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains(" hook (") && lower.contains(") failed")
    })
}

pub fn monitor_startup_failure_detail(issue: u64, screen: Option<&str>) -> String {
    let screen = screen.unwrap_or_default();
    if let Some(detail) = super::runtime_events::codex_windows_sandbox_startup_error(screen) {
        return detail;
    }
    // Issue #7465: gwt observes the initial prompt only through its managed
    // hooks, so a failing hook would otherwise end in the 180s timeout.
    if let Some(line) = startup_hook_failure_line(screen) {
        return format!(
            "Issues startup failed: managed hook failed before the initial prompt; last output: {}; {}",
            line.trim().chars().take(800).collect::<String>(),
            gwt_agent::TRANSIENT_LAUNCH_RETRY_HINT
        );
    }
    let owner = format!("#{issue}");
    let mut in_prompt_box = false;
    let unsubmitted = screen.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with('╭') || line.starts_with('╰') {
            in_prompt_box = line.starts_with('╭');
            return false;
        }
        let Some(composer) = line.strip_prefix('›').or_else(|| {
            // Grok's composer is inside a rounded box, while submitted
            // conversation history also uses ❯ outside that box.
            in_prompt_box
                .then_some(line.trim_start_matches('│').trim_start())?
                .strip_prefix('❯')
        }) else {
            return false;
        };
        let mut words = composer.split_whitespace();
        words.next() == Some("$gwt-execute") && words.next() == Some(owner.as_str())
    });
    let blocked_hook = screen.lines().rev().find(|line| {
        let lower = line.to_ascii_lowercase();
        (lower.contains("userpromptsubmit") || lower.trim_start().starts_with("prompt "))
            && lower.contains("hook")
            && ["blocked", "rejected", "denied"]
                .iter()
                .any(|word| lower.contains(word))
    });
    let authentication = screen.lines().rev().find(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower.starts_with("sign in to grok") || lower.starts_with("enter your api key")
    });
    let confirmation = screen.lines().rev().find(|line| {
        line.trim()
            .to_ascii_lowercase()
            .starts_with("do you trust ")
    });
    let observation = if blocked_hook.is_some() {
        "initial prompt rejected by hook"
    } else if authentication.is_some() {
        "authentication required before initial prompt can start"
    } else if confirmation.is_some() {
        "confirmation required: folder trust must be granted before initial prompt can start"
    } else if unsubmitted {
        "initial prompt was not submitted"
    } else {
        "no initial prompt submission or tool activity"
    };
    let error = blocked_hook
        .or(authentication)
        .or(confirmation)
        .or_else(|| {
            screen.lines().find(|line| {
                let lower = line.to_ascii_lowercase();
                lower.contains("could not read windows sandbox configuration")
                    || lower.contains("error")
                    || lower.contains("failed")
            })
        })
        .map(|line| {
            format!(
                "; last output: {}",
                line.trim().chars().take(800).collect::<String>()
            )
        })
        .unwrap_or_default();
    format!(
        "{MONITOR_STARTUP_TIMEOUT_PREFIX}180s: {observation}{error}; {}",
        gwt_agent::TRANSIENT_LAUNCH_RETRY_HINT
    )
}

#[doc(hidden)]
pub fn prepare_scheduler_handoff_delivery(
    prefs_path: &Path,
    issue_number: u64,
    session: &gwt_agent::Session,
    target_window_id: &str,
    delivery_id: Option<&str>,
    materializer_id: &str,
    bind_existing_session: bool,
) -> Result<Option<crate::AutonomousHandoffDeliveryPreparation>, String> {
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let preparation =
        crate::prepare_autonomous_handoff_delivery_from_prefs(prefs_path, issue_number, &now)
            .map_err(|error| format!("failed to prepare the autonomous answer: {error}"))?;
    // A new Resume pane receives a new gwt Session; its launch worker binds that final identity.
    // Only an existing writable pane can bind the asking Session here.
    if let (true, Some(crate::AutonomousHandoffDeliveryPreparation::Ready(prepared))) =
        (bind_existing_session, preparation.as_ref())
    {
        let bound = super::installation::autonomous_handoff_delivery_target_for_session(
            session,
            issue_number,
            target_window_id,
            delivery_id,
            materializer_id,
        )
        .and_then(|target| {
            crate::bind_autonomous_handoff_delivery_target_from_prefs(
                prefs_path,
                &prepared.handoff_id,
                &prepared.session_id,
                prepared.attempt,
                &target,
            )
            .map_err(|error| format!("failed to bind the autonomous answer target: {error}"))
        });
        if !matches!(bound, Ok(true)) {
            let error = bound.err().unwrap_or_else(|| {
                "autonomous answer target no longer matches its durable attempt".to_string()
            });
            let _ = crate::record_autonomous_handoff_delivery_failure_from_prefs(
                prefs_path,
                &prepared.handoff_id,
                &prepared.session_id,
                prepared.attempt,
                &error,
                &now,
            );
            return Err(error);
        }
    }
    Ok(preparation)
}

pub(crate) struct OwnerAnswerDelivery {
    pub feedback: LaunchFeedbackContext,
    pub source: Option<SchedulerAgentFailureSource>,
    pub submitted: bool,
    pub result: super::events::OwnerReply,
}

/// The existing protected answer transaction, executed by the physical owner.
/// The caller supplies an immutable Issue/delivery intent; the attempt, target,
/// grant fence and exact Session lease are all captured here.
pub(crate) fn deliver_existing_answer(
    mut launch: MonitorLaunch,
    session: gwt_agent::Session,
    issuer: crate::agent_capability::AgentCapabilityIssuer,
    token: Option<String>,
    writers: super::agent_dispatch::PtyWriterRegistry,
    writer: Arc<super::agent_dispatch::PtyWriterEntry>,
    snapshot: crate::SchedulerWindowSnapshot,
) -> Result<OwnerAnswerDelivery, String> {
    launch.check_current()?;
    let issue = launch.issue()?;
    if session.linked_issue_number != Some(issue) {
        return Err("autonomous answer target Session is not linked to this Issue".into());
    }
    let prefs_path = crate::scheduler_prefs_path_for_repo_path(&launch.root);
    let pending = crate::pending_autonomous_handoff_resumption_from_prefs(&prefs_path, issue)
        .map_err(|error| error.to_string())?
        .ok_or("autonomous answer is no longer pending")?;
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let asking = gwt_agent::Session::load(&sessions.join(format!("{}.toml", pending.session_id)))
        .map_err(|error| error.to_string())?;
    if asking.agent_id != session.agent_id
        || asking.exact_resume_session_id() != session.exact_resume_session_id()
        || session.exact_resume_session_id().is_none()
    {
        return Err("autonomous answer native conversation changed before owner delivery".into());
    }
    if let Some(delivery_id) = &launch.feedback.scheduler_delivery_id {
        let snapshot_tabs = std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]);
        let claim = super::installation::SchedulerLaunchClaimInput {
            project_root: launch.root.clone(),
            issue_number: issue,
            delivery_id: delivery_id.clone(),
            materializer_window_id: launch.id.clone(),
            materializer_id: launch.materializer_id.clone(),
            materializer_pid: std::process::id(),
            fallback_timeout: super::installation::local_scheduler_fallback_projection_timeout(),
            snapshot: Some(snapshot),
            snapshot_tabs,
        };
        if !claim.claim_or_reuse().map_err(|error| error.to_string())? {
            return Err("autonomous answer delivery belongs to another materializer".into());
        }
    }
    let preparation = prepare_scheduler_handoff_delivery(
        &prefs_path,
        issue,
        &session,
        &launch.id,
        launch.feedback.scheduler_delivery_id.as_deref(),
        &launch.materializer_id,
        true,
    )?;
    let attempt = match preparation {
        Some(crate::AutonomousHandoffDeliveryPreparation::Ready(attempt)) => attempt,
        Some(crate::AutonomousHandoffDeliveryPreparation::Backoff {
            retry_not_before, ..
        }) => {
            return Err(format!(
                "answered autonomous handoff delivery is in backoff until {retry_not_before}"
            ))
        }
        Some(crate::AutonomousHandoffDeliveryPreparation::Ambiguous { reason, .. }) => {
            return Err(reason)
        }
        _ => {
            return Ok(OwnerAnswerDelivery {
                feedback: launch.feedback,
                source: launch.source,
                submitted: false,
                result: Ok(
                    json!({"id":launch.id,"incarnation":launch.incarnation,"submitted":false,"pending":true}),
                ),
            })
        }
    };
    launch.feedback.scheduler_autonomous_handoff = Some(attempt.clone());
    launch.feedback.scheduler_autonomous_submit_started = true;
    let prompt = format!("{}\r", attempt.prompt);
    let write = || -> Result<(), String> {
        launch.check_current()?;
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)?;
        let held_session = match identity.as_ref() {
            Some(identity) => HeldMonitorPromptSession::Bound(identity),
            None => HeldMonitorPromptSession::Unbound(&session),
        };
        let commit = || -> Result<(), String> {
            launch.check_current()?;
            if let Some(binding) = &session.execution_binding {
                if !token
                    .as_deref()
                    .is_some_and(|token| issuer.active_token_is_current(token, binding))
                {
                    return Err(
                        "autonomous answer capability changed before physical submit".into(),
                    );
                }
            }
            super::agent_dispatch::write_current_pane_input(
                &writers,
                &launch.id,
                &writer,
                &prompt,
                Some(held_session),
            )
        };
        if let Some(identity) = identity.as_ref() {
            crate::cli::execution_state::with_current_active_session_execution_identity_lease(
                &sessions, identity, commit,
            )
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "autonomous answer producing Session changed".to_string())?
        } else {
            gwt_agent::with_session_lease(&sessions, &session.id, |current| {
                if current.created_at != session.created_at
                    || current.worktree_path != session.worktree_path
                    || current.agent_id != session.agent_id
                    || current.execution_binding.is_some()
                    || current.exact_resume_session_id() != session.exact_resume_session_id()
                {
                    return Err(std::io::Error::other(
                        "autonomous answer Session changed before physical submit",
                    ));
                }
                commit().map_err(std::io::Error::other)
            })
            .map_err(|error| error.to_string())
        }
    };
    if let Err(error) = write() {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        let marker = crate::mark_autonomous_handoff_delivery_ambiguous_from_prefs(
            &prefs_path,
            &attempt.handoff_id,
            &attempt.session_id,
            attempt.attempt,
            &error,
            &now,
        );
        let reason = match marker {
            Ok(true) => {
                format!("{error}; autonomous answer outcome is ambiguous and requires human review")
            }
            Ok(false) => format!("{error}; autonomous answer durable attempt changed"),
            Err(marker) => {
                format!("{error}; ambiguous durable state could not be recorded: {marker}")
            }
        };
        return Ok(OwnerAnswerDelivery {
            feedback: launch.feedback,
            source: launch.source,
            submitted: false,
            result: Err(reason),
        });
    }
    let committed = launch.commit_launch(true);
    let (source, result) = match committed {
        Ok(source) => (
            source,
            Ok(json!({"id":launch.id,"incarnation":launch.incarnation,
            "submitted":true,"handoff_id":attempt.handoff_id,"session_id":attempt.session_id,"attempt":attempt.attempt})),
        ),
        Err(error) => (
            launch.source,
            Err(format!(
                "autonomous answer submitted; Monitor ACK requires reconciliation: {error}"
            )),
        ),
    };
    Ok(OwnerAnswerDelivery {
        feedback: launch.feedback,
        source,
        submitted: true,
        result,
    })
}

fn requeue_account_dialog(
    root: &Path,
    id: &str,
    source: &SchedulerAgentFailureSource,
) -> Result<bool, String> {
    let SchedulerAgentFailureSource::Bound {
        issue_number,
        identity,
    } = source
    else {
        return Ok(false);
    };
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let (_, released) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        if !source.matches(&monitor, id) || !prefs.enabled {
            return Ok(false);
        }
        let target = crate::SchedulerStopTarget {
            issue_number: *issue_number,
            claim_id: identity.claim_id.clone(),
            delivery_id: identity.delivery_id.clone(),
            window_id: identity.window_id.clone(),
        };
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        if !matches!(
            monitor.failover_restart(
                &target,
                "Claude account confirmation required. Starting a fresh conversation.",
                &now
            ),
            crate::SchedulerFailoverOutcome::Restarting { .. }
        ) {
            return Err(std::io::Error::other(
                "Unable to release the blocked Claude launch",
            ));
        }
        *prefs = monitor.prefs();
        Ok(true)
    })
    .map_err(|error| error.to_string())?;
    Ok(released)
}

#[cfg(test)]
mod restore_tests {
    use super::*;

    #[test]
    fn account_dialog_requeues_only_the_observed_launch_as_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let root = dir.path().join("repo");
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let id = "project::agent";
        let mut prefs = crate::SchedulerPrefs {
            enabled: true,
            ..Default::default()
        };
        prefs.launched_issues.push(crate::SchedulerLaunchedIssue {
            issue_number: 42,
            window_id: id.into(),
        });
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        let monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        let source = SchedulerAgentFailureSource::Bound {
            issue_number: 42,
            identity: monitor.launch_identity(42),
        };
        requeue_account_dialog(&root, id, &source).unwrap();
        let saved = crate::load_scheduler_prefs(&path).unwrap();
        assert!(saved.launched_issues.is_empty());
        assert_eq!(
            saved.queued_launch_session_strategies.get(&42),
            Some(&crate::SchedulerLaunchSessionStrategy::FreshRequired)
        );
        prefs.launched_issues[0].window_id = "project::replacement".into();
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        requeue_account_dialog(&root, id, &source).unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&path).unwrap().launched_issues[0].window_id,
            "project::replacement"
        );
    }

    #[test]
    fn restored_launch_resolves_current_window_owner_instead_of_saved_issue() {
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let root = dir.path().join("repo");
        let mut source = gwt_agent::Session::new(&root, "work", gwt_agent::AgentId::Codex);
        source.linked_issue_number = Some(5286);
        let mut row: crate::PersistedWindowState = serde_json::from_value(json!({
            "id": "agent", "title": "Start Work", "preset": "agent",
            "z_index": 0, "status": "stopped",
        }))
        .unwrap();
        row.session_id = Some(source.id.clone());
        let id = format!("{}::agent", gwt_core::paths::project_scope_hash(&root));
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut prefs = crate::SchedulerPrefs::default();
        let capture = |row: &crate::PersistedWindowState| {
            capture_restored_launch(
                &root,
                &id,
                1,
                "host",
                Arc::new(AtomicBool::new(true)),
                &source,
                Some(row),
            )
            .unwrap()
            .and_then(|launch| launch.feedback.scheduler_issue_number)
        };
        // A historical binding without a current launch cannot claim a restore.
        prefs.launch_bindings.insert(id.clone(), 5286);
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert_eq!(capture(&row), None);
        prefs.launched_issues.push(crate::SchedulerLaunchedIssue {
            issue_number: 42,
            window_id: id.clone(),
        });
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert_eq!(capture(&row), Some(42));
        prefs.launched_issues[0].window_id = "another-project::agent".into();
        let foreign = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        assert_eq!(restored_issue_number(&foreign, &source, &id, &row), None);
        row.session_id = Some("another-session".into());
        assert_eq!(capture(&row), None);
    }
}
