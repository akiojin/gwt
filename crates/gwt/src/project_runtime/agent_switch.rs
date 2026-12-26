//! Cooperative switching beside the fixed project's physical runtime owner.
use super::agent_dispatch::PtyWriterEntry;
use crate as gwt;
use gwt::scheduler::{
    AgentSwitchAction, AgentSwitchDisposition, AgentSwitchIntent, AgentSwitchStage,
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
};

pub(crate) struct AgentSwitchSourceExited {
    pub operation_id: String,
    pub proof: gwt::scheduler::SchedulerRuntimeStopRequest,
    pub pty: Arc<gwt_terminal::PtyHandle>,
}

pub(super) fn apply_action(
    root: &Path,
    sessions: &Path,
    action: AgentSwitchAction,
) -> Result<gwt::scheduler::AgentSwitchSnapshot, String> {
    recover_previous_host_intents(root).map_err(|error| error.to_string())?;
    gwt::scheduler::mutate_project_agent_switch(root, sessions, action)
}

pub(super) fn drive_pending(
    root: &Path,
    sessions: &Path,
    entries: &[Arc<PtyWriterEntry>],
    writers: &Arc<RwLock<HashMap<String, Arc<PtyWriterEntry>>>>,
    target_waited: &mut bool,
    retire: impl Fn(AgentSwitchSourceExited),
) -> Result<gwt::scheduler::AgentSwitchSnapshot, String> {
    let path = gwt::scheduler_prefs_path_for_repo_path(root);
    if let Some(_guard) = SwitchTickGuard::claim(root) {
        recover_previous_host_intents(root).map_err(|error| error.to_string())?;
        ask_seats_of_a_stopping_project(root, sessions).map_err(|error| error.to_string())?;
        let prefs = gwt::load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
        for intent in local_pending_switches(&prefs) {
            if let Err(error) = drive_switch(
                root,
                sessions,
                intent,
                entries,
                writers,
                target_waited,
                &retire,
            ) {
                gwt::try_mutate_scheduler_prefs(&path, |prefs| {
                    if let Some(current) =
                        prefs.agent_switch_intents.get(&intent.request.operation_id)
                    {
                        if error.kind() == io::ErrorKind::WouldBlock
                            && matches!(
                                current.stage,
                                AgentSwitchStage::Requested | AgentSwitchStage::CheckpointVerified
                            )
                        {
                            prefs
                                .transition_agent_switch(
                                    &intent.request.operation_id,
                                    current.stage,
                                    Some(error.to_string()),
                                )
                                .map_err(switch_io)?;
                            return Ok(());
                        }
                        let stage = if matches!(
                            current.stage,
                            AgentSwitchStage::StoppingCurrent | AgentSwitchStage::LaunchingNext
                        ) {
                            AgentSwitchStage::Unknown
                        } else {
                            AgentSwitchStage::Failed
                        };
                        if !matches!(
                            current.stage,
                            AgentSwitchStage::Cancelled
                                | AgentSwitchStage::Completed
                                | AgentSwitchStage::Failed
                                | AgentSwitchStage::Unknown
                                | AgentSwitchStage::Returned
                                | AgentSwitchStage::Resuming
                        ) {
                            prefs
                                .transition_agent_switch(
                                    &intent.request.operation_id,
                                    stage,
                                    Some(error.to_string()),
                                )
                                .map_err(switch_io)?;
                        }
                    }
                    Ok(())
                })
                .map_err(|error| error.to_string())?;
            }
        }
    }
    gwt::load_scheduler_prefs(&path)
        .map(|prefs| {
            prefs.agent_switch_snapshot(gwt_core::paths::project_scope_hash(root).as_str())
        })
        .map_err(|error| error.to_string())
}

/// Issue #9165: a stopping Project asks every seat that runs here, once, to
/// finish the piece of work it is on, save it and end. A seat that cannot be
/// asked stays in the list of remaining seats, where a person decides.
fn ask_seats_of_a_stopping_project(root: &Path, sessions: &Path) -> io::Result<()> {
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root))?;
    for issue_number in
        prefs.seats_to_ask_before_stop(&gwt::process::current_hostname(), Some(std::process::id()))
    {
        let stop = gwt::scheduler::AgentSwitchStop {
            reason: "The Project is stopping".into(),
            project_deadline_ms: prefs.stop_deadline_ms,
            by: None,
            next: gwt::scheduler::TaskStopNext::Hold,
            renews: false,
        };
        if let Err(error) =
            gwt::scheduler::request_save_before_stop(root, sessions, issue_number, stop)
        {
            tracing::info!(issue_number, %error, "a seat of the stopping Project was not asked to save");
        }
    }
    Ok(())
}

pub(super) fn has_pending_local_switch(root: &Path) -> io::Result<bool> {
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root))?;
    let pending = local_pending_switches(&prefs).next().is_some();
    Ok(pending)
}

fn local_pending_switches(prefs: &gwt::SchedulerPrefs) -> impl Iterator<Item = &AgentSwitchIntent> {
    let host = gwt::process::current_hostname();
    let host_pid = std::process::id();
    let host_started_at = gwt::process::host_process_start_time(host_pid);
    prefs.agent_switch_intents.values().filter(move |intent| {
        intent.source.assignment.host_id == host
            && intent.runtime_stop.as_ref().is_some_and(|proof| {
                proof.host_pid == host_pid && Some(proof.host_started_at) == host_started_at
            })
            && !matches!(
                intent.stage,
                AgentSwitchStage::Completed
                    | AgentSwitchStage::Cancelled
                    | AgentSwitchStage::Failed
                    | AgentSwitchStage::Unknown
                    | AgentSwitchStage::Returned
                    | AgentSwitchStage::Resuming
            )
    })
}

fn switch_io(error: impl ToString) -> io::Error {
    io::Error::other(error.to_string())
}

fn checkpoint_input_revision(
    stage: AgentSwitchStage,
    saved: Option<u64>,
    current: Option<u64>,
) -> io::Result<u64> {
    let current = current.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "Source input observation is unavailable",
        )
    })?;
    if stage == AgentSwitchStage::CheckpointVerified && saved != Some(current) {
        return Err(switch_io(
            "New input invalidated the saved checkpoint. Current work is kept; request another switch.",
        ));
    }
    Ok(current)
}

fn switch_host_was_replaced(pid: u32, started_at: u64) -> bool {
    gwt::process::host_process_liveness(pid) == Some(false)
        || gwt::process::host_process_start_time(pid).is_some_and(|current| current != started_at)
}

fn recover_previous_host_intents(root: &Path) -> io::Result<()> {
    let path = gwt::scheduler_prefs_path_for_repo_path(root);
    let observed = gwt::load_scheduler_prefs(&path)?;
    let host = gwt::process::current_hostname();
    let abandoned: Vec<_> = observed
        .agent_switch_intents
        .values()
        .filter(|intent| {
            intent.source.assignment.host_id == host
                && !matches!(
                    intent.stage,
                    AgentSwitchStage::Completed
                        | AgentSwitchStage::Cancelled
                        | AgentSwitchStage::Failed
                        | AgentSwitchStage::Unknown
                        | AgentSwitchStage::Returned
                        | AgentSwitchStage::Resuming
                )
                && intent.runtime_stop.as_ref().is_none_or(|proof| {
                    switch_host_was_replaced(proof.host_pid, proof.host_started_at)
                })
        })
        .cloned()
        .collect();
    if abandoned.is_empty() {
        return Ok(());
    }
    gwt::try_mutate_scheduler_prefs(&path, |prefs| {
        for old in &abandoned {
            if prefs.agent_switch_intents.get(&old.request.operation_id) != Some(old) {
                continue;
            }
            if matches!(
                old.stage,
                AgentSwitchStage::Requested
                    | AgentSwitchStage::Checkpointing
                    | AgentSwitchStage::CheckpointVerified
            ) {
                prefs
                    .cancel_agent_switch_of_ended_host(&old.request.operation_id)
                    .map_err(switch_io)?;
            } else {
                prefs.transition_agent_switch(&old.request.operation_id, AgentSwitchStage::Unknown,
                    Some("Host restarted after stopping began. Open the saved work in Monitor; no stop is replayed.".into())).map_err(switch_io)?;
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// Deduplicate work on the existing Host worker pool; this is not authority.
struct SwitchTickGuard(PathBuf);
static SWITCH_TICKS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
impl SwitchTickGuard {
    fn claim(root: &Path) -> Option<Self> {
        let mut active = SWITCH_TICKS.get_or_init(Mutex::default).lock().ok()?;
        active
            .insert(root.to_path_buf())
            .then(|| Self(root.to_path_buf()))
    }
}
impl Drop for SwitchTickGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = SWITCH_TICKS.get_or_init(Mutex::default).lock() {
            active.remove(&self.0);
        }
    }
}

fn checkpoint_prompt(intent: &AgentSwitchIntent) -> String {
    let operation = &intent.request.operation_id;
    let source = intent.source.assignment.issue_number.unwrap_or_default();
    let (purpose, resume, next_issue) = match intent.request.target_issue_number {
        _ if intent.stop.as_ref().is_some_and(|stop| stop.renews) => (
            "before gwt goes on with it in a new conversation, because this one is nearly full. Begin no other piece of work".into(),
            " Pass no resume_condition. Before you save, run handover.save once with params.decisions, params.disputes, params.state and params.unfinished for the next conversation, unless you did so and nothing changed since.",
            "another Issue".into(),
        ),
        _ if intent.stop.is_some() => (
            "before this seat ends. Finish the piece of work you are on now and begin no other; the Issue itself goes on later".into(),
            " Pass no resume_condition.",
            "another Issue".into(),
        ),
        Some(target) => (
            format!("before switching this member to Issue #{target}"),
            "",
            format!("Issue #{target}"),
        ),
        None => (
            "before returning this member's slot".into(),
            " Include resume_condition with blocker_numbers (the source Issue's declared incomplete blockers), reason, and next_action.",
            "another Issue".into(),
        ),
    };
    format!(
        "GWT checkpoint request {operation}: save the current Issue #{source} {purpose}. Continue only the current owner in this process. Read issue.monitor.switch.read for this exact operation before acting. Save only while it is checkpointing; if absent, cancelled, failed or unknown, keep current and clear any declared wait without saving for this request. If already verified, do not save it again. Prepare a coherent checkpoint with your ordinary verification, commit and push workflow; never mark unrun checks PASS. First post a Board handoff for Issue #{source} containing the exact UUID token {operation} and the continuation; confirm its link in your canonical Work. Then record the final workspace.update with status=idle, summary containing the same UUID, nonempty progress_summary and next_action, so the saved Work remains Paused after Board reflection. Commit and push the source changes and immutable Work shards, leaving tracked/untracked state clean. Then call gwtd JSON operation issue.monitor.switch.ack with operation_id={operation}, head=<actual HEAD SHA>, work_id=<your canonical Work ID>, board_entry_id=<the handoff entry ID>.{resume} The Host independently verifies these records and the live upstream. Do not complete or block the unfinished execution, kill a process, or start {next_issue} in this provider. Declare issue.monitor.wait with number={source} and resume_condition=switch cancelled or saved work resumed, then end the turn after ACK; keep the source unchanged. If a coherent checkpoint cannot be saved, report the reason and keep current.\r"
    )
}

/// Observe the completed body write in an explicitly armed isolated fixture.
/// This seam is absent from ordinary builds and never changes submit policy.
#[cfg(all(debug_assertions, feature = "test-gh-guard"))]
fn pause_checkpoint_input_for_test(
    root: &Path,
    intent: &AgentSwitchIntent,
    phase: &str,
    revision: u64,
    bytes: usize,
) -> io::Result<()> {
    let Some(path) = std::env::var_os("GWT_TEST_SWITCH_BODY_GATE").map(PathBuf::from) else {
        return Ok(());
    };
    let marker = |suffix: &str| path.with_extension(suffix);
    let armed = match std::fs::read(marker("armed")) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let operation = intent.request.operation_id.as_str();
    if armed["root"].as_str() != root.to_str()
        || armed["operation"].as_str() != Some(operation)
        || armed["phase"].as_str().unwrap_or("after_body") != phase
    {
        return Ok(());
    }
    std::fs::rename(marker("armed"), marker("claimed"))?;
    let proof = intent.runtime_stop.as_ref().expect("checkpoint runtime");
    std::fs::write(
        marker("reached.tmp"),
        serde_json::to_vec(&serde_json::json!({
            "operation": operation,
            "host_pid": std::process::id(),
            "incarnation": proof.runtime_incarnation,
            "source_input_revision": revision,
            "body_bytes": bytes,
            "phase": phase,
        }))?,
    )?;
    std::fs::rename(marker("reached.tmp"), marker("reached"))?;
    // test-hygiene: allow-wall-clock-deadline Only bounds an explicitly armed fixture; the matching release establishes ordering.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if std::fs::read_to_string(marker("release")).is_ok_and(|value| value == operation) {
            return Ok(());
        }
        // test-hygiene: allow-wall-clock-deadline Only prevents a broken fixture from holding the source Session indefinitely.
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "checkpoint body fixture was not released",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(all(debug_assertions, feature = "test-gh-guard"))]
fn checkpoint_attempt_finished_for_test(
    root: &Path,
    intent: &AgentSwitchIntent,
    error: Option<String>,
) -> io::Result<()> {
    let Some(path) = std::env::var_os("GWT_TEST_SWITCH_BODY_GATE").map(PathBuf::from) else {
        return Ok(());
    };
    let armed: serde_json::Value = match std::fs::read(path.with_extension("claimed")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if armed["root"].as_str() != root.to_str()
        || armed["operation"].as_str() != Some(intent.request.operation_id.as_str())
    {
        return Ok(());
    }
    // SwitchTickGuard serializes attempts for this root. Keep the first
    // claimed attempt's result when a later natural retry succeeds.
    if path.with_extension("finished").exists() {
        return Ok(());
    }
    std::fs::write(
        path.with_extension("finished.tmp"),
        serde_json::to_vec(&serde_json::json!({
            "operation": intent.request.operation_id, "error": error,
        }))?,
    )?;
    std::fs::rename(
        path.with_extension("finished.tmp"),
        path.with_extension("finished"),
    )
}

fn set_switch_reason(root: &Path, intent: &AgentSwitchIntent, reason: &str) -> io::Result<()> {
    gwt::try_mutate_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root), |prefs| {
        if prefs.agent_switch_intents.get(&intent.request.operation_id) == Some(intent)
            && intent.reason.as_deref() != Some(reason)
        {
            prefs
                .transition_agent_switch(
                    &intent.request.operation_id,
                    intent.stage,
                    Some(reason.into()),
                )
                .map_err(switch_io)?;
        }
        Ok(())
    })?;
    Ok(())
}

fn checkpoint_activity_reason(observation: &gwt::scheduler::AgentSwitchCwdObservation) -> String {
    // Bound the existing reason shown in the UI; PIDs are observations, not stop authority.
    let matching = &observation.matching_pids;
    let unknown = &observation.unknown_pids;
    format!(
        "Waiting for background work and a complete activity observation. Current work is kept. Observed worktree PIDs: {:?} ({} total); unknown cwd PIDs: {:?} ({} total); census complete: {}.",
        &matching[..matching.len().min(8)],
        matching.len(),
        &unknown[..unknown.len().min(8)],
        unknown.len(),
        observation.complete,
    )
}

fn current_switch_runtime(
    root: &Path,
    intent: &AgentSwitchIntent,
    sessions: &Path,
) -> io::Result<bool> {
    source_idle_since(root, intent, sessions).map(|since| since.is_some())
}

/// When the exact source ended its turn, or `None` while it is at work.
fn source_idle_since(
    root: &Path,
    intent: &AgentSwitchIntent,
    sessions: &Path,
) -> io::Result<Option<gwt_core::timestamp::UtcTimestamp>> {
    let Some(expected) = intent.runtime_stop.as_ref() else {
        return Ok(None);
    };
    let observed = gwt::monitor_duplicate_runtime::capture_stop_request(
        root,
        expected.issue_number,
        &expected.window_id,
        Some(&expected.session_id),
        &expected.requested_at,
    )?;
    if observed.as_ref() != Some(expected) {
        return Ok(None);
    }
    let runtime = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(
        sessions,
        expected.host_pid,
        &expected.session_id,
    ))?;
    Ok((runtime.status == gwt_agent::AgentStatus::Idle
        && runtime.is_current_normal_stop()
        && expected.matches_runtime(&expected.session_id, expected.host_pid, &runtime))
    .then_some(runtime.updated_at))
}

/// Give up a request to save that could not be typed, and send the seat, which
/// ended its turn for it, back to its Issue (agent-seat-and-conversation
/// FR-040).
fn give_up_save_request(
    root: &Path,
    sessions: &Path,
    intent: &AgentSwitchIntent,
    entry: &Arc<PtyWriterEntry>,
    writers: &Arc<RwLock<HashMap<String, Arc<PtyWriterEntry>>>>,
    revision: u64,
) -> io::Result<()> {
    let operation = &intent.request.operation_id;
    let (_, given_up) = gwt::try_mutate_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(root),
        |prefs| {
            if prefs.agent_switch_intents.get(operation) != Some(intent) {
                return Ok(false);
            }
            prefs
                .transition_agent_switch(
                    operation,
                    AgentSwitchStage::Failed,
                    Some("Programs that still run in the worktree kept gwt from asking for a save. Current work is kept; stop them before you ask again.".into()),
                )
                .map_err(switch_io)?;
            Ok(true)
        },
    )?;
    let Some(proof) = intent.runtime_stop.as_ref().filter(|_| given_up) else {
        return Ok(());
    };
    let text = format!(
        "[gwt] The request to save and end this turn is withdrawn: programs that still run in this worktree kept gwt from it. Go on with Issue #{}.\r",
        proof.issue_number
    );
    let reservation = Arc::clone(&entry.handle)
        .reserve_input_transaction()
        .map_err(switch_io)?;
    let refused = |details: &str| gwt_terminal::TerminalError::PtyIoError {
        details: details.into(),
    };
    let mut body_typed = false;
    super::agent_dispatch::drive_verified_pane_submit(
        &text,
        reservation.bracketed_paste_enabled(),
        1,
        |bytes| {
            gwt::cli::execution_state::with_current_active_session_execution_identity_lease(
                sessions,
                &proof.execution_identity,
                || {
                    reservation.write_input_authorized(bytes, |commit| {
                        super::agent_dispatch::with_current_monitor_prompt_input(
                            entry,
                            Some(
                                crate::monitor_duplicate_runtime::HeldMonitorPromptSession::Bound(
                                    &proof.execution_identity,
                                ),
                            ),
                            || {
                                if !exact_writer_is_current(writers, intent, entry) {
                                    return Err(refused("the seat was replaced"));
                                }
                                if body_typed {
                                    return commit(&mut || {});
                                }
                                reservation.with_unchanged_ordinary_input(revision, || {
                                    commit(&mut || body_typed = true)
                                })
                            },
                        )
                    })
                },
            )
            .map_err(|error| error.to_string())?
            .ok_or("the seat ended")?
            .map_err(|error| error.to_string())
        },
        std::thread::sleep,
        || Ok(false),
    )
    .map_err(switch_io)?;
    Ok(())
}

fn exact_writer_is_current(
    writers: &Arc<RwLock<HashMap<String, Arc<PtyWriterEntry>>>>,
    intent: &AgentSwitchIntent,
    entry: &Arc<PtyWriterEntry>,
) -> bool {
    writers.read().ok().is_some_and(|current| {
        current
            .get(&intent.source.window_id)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
    })
}

fn checkpoint_saved(intent: &AgentSwitchIntent, sessions: &Path) -> io::Result<()> {
    let proof = intent
        .runtime_stop
        .as_ref()
        .ok_or_else(|| switch_io("Exact source runtime is unavailable"))?;
    let checkpoint = intent
        .checkpoint
        .as_ref()
        .ok_or_else(|| switch_io("Source checkpoint is absent"))?;
    let source = gwt_agent::Session::load(&sessions.join(format!("{}.toml", proof.session_id)))?;
    if gwt_agent::SessionExecutionIdentity::from_session(&source)
        .map_err(switch_io)?
        .as_ref()
        != Some(&proof.execution_identity)
    {
        return Err(switch_io(
            "Source execution identity changed after checkpoint",
        ));
    }
    let worktree = &proof.execution_identity.worktree_path;
    gwt::scheduler::verify_switch_git_checkpoint(worktree, &checkpoint.verified_head)?;
    gwt::scheduler::verify_switch_continuation(
        worktree,
        &source.id,
        &intent.request.operation_id,
        &checkpoint.work_id,
        &checkpoint.board_entry_id,
    )
}

fn prepare_switch_target(
    root: &Path,
    intent: &AgentSwitchIntent,
    number: u64,
) -> io::Result<(
    gwt::SchedulerState,
    Vec<super::installation::SchedulerAdmissionFileStamp>,
)> {
    let pending = |error: String| io::Error::new(io::ErrorKind::WouldBlock, error);
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + std::time::Duration::from_secs(30),
    );
    let (owner, repo) = gwt::scheduler_worker::github_remote_owner_and_repo(root)
        .map_err(|error| pending(error.to_string()))?;
    let cache_root = gwt::issue_cache::issue_cache_root_for_repo_path(root)
        .unwrap_or_else(|| gwt::issue_cache::issue_cache_root_for_repo_slug(&owner, &repo));
    let cached = gwt::scheduler_worker::load_cached_scheduler_candidate(&cache_root, number)
        .ok_or_else(|| {
            pending(
                "Next issue metadata is unavailable. Current work is kept; refresh plans.".into(),
            )
        })?;
    gwt::scheduler_worker::try_refresh_scheduler_candidate(root, &owner, &repo, &cached).map_err(
        |error| {
            pending(format!(
                "Next issue could not be checked. Current work is kept: {error}"
            ))
        },
    )?;
    let mut dependencies = Vec::new();
    let mut monitor =
        super::installation::prepare_scheduler_spawn_capacity(root, number, &mut dependencies)
            .map_err(pending)?;
    // Keep the candidate loaded with the admission stamps. A concurrent cache
    // refresh can supersede the earlier network response before hydration.
    let planned = monitor
        .inbox_item(number)
        .map(|item| item.issue.clone())
        .ok_or_else(|| {
            pending("Next issue could not be hydrated for admission. Refresh plans.".into())
        })?;
    let entry = gwt_github::Cache::new(cache_root)
        .load_entry(gwt_github::IssueNumber(number))
        .ok_or_else(|| {
            pending("Next issue metadata changed during inspection. Refresh plans.".into())
        })?;
    let claims = gwt_github::issue_auto_claim::extract_claim_comments(&entry.snapshot.comments);
    if let Some(claim) = gwt_github::issue_auto_claim::select_winning_claim(
        &claims,
        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
    ) {
        monitor.record_blocked_by_claim(
            planned,
            claim.owner.clone(),
            claim.expires_at.clone(),
            Some(&claim.claim_id),
        );
    }
    let reasons = monitor.agent_switch_target_exclusions(intent);
    if !reasons.is_empty() {
        return Err(pending(format!(
            "Waiting for the next issue. Current work is kept: {}",
            reasons.join("; ")
        )));
    }
    if dependencies
        .iter()
        .any(|dependency| !dependency.is_current())
    {
        return Err(pending(
            "Next issue metadata changed during inspection. Current work is kept.".into(),
        ));
    }
    Ok((monitor, dependencies))
}

fn drive_switch(
    root: &Path,
    sessions: &Path,
    intent: &AgentSwitchIntent,
    entries: &[Arc<PtyWriterEntry>],
    writers: &Arc<RwLock<HashMap<String, Arc<PtyWriterEntry>>>>,
    target_waited: &mut bool,
    retire: impl Fn(AgentSwitchSourceExited),
) -> io::Result<bool> {
    use AgentSwitchStage::*;
    let path = gwt::scheduler_prefs_path_for_repo_path(root);
    let host = gwt::process::current_hostname();
    let current = gwt::load_scheduler_prefs(&path)?;
    if current
        .agent_switch_intents
        .get(&intent.request.operation_id)
        != Some(intent)
    {
        return Ok(false);
    }
    let target_issue = intent.request.target_issue_number;
    if matches!(intent.stage, Requested | Checkpointing | CheckpointVerified)
        && (!current.agent_switch_source_unchanged(intent, &host)
            || !current.agent_switch_destination_available(root, intent, &host))
    {
        let reason = match intent.request.disposition {
            AgentSwitchDisposition::SwitchToTarget => {
                "The current assignment or next plan changed. Current work is kept; refresh plans."
            }
            AgentSwitchDisposition::SaveAndReturn if intent.stop.is_some() => {
                "The seat changed, or the Project was started again. Current work is kept."
            }
            AgentSwitchDisposition::SaveAndReturn => {
                "The current assignment or return dependencies changed. Current work is kept."
            }
        };
        gwt::try_mutate_scheduler_prefs(&path, |prefs| {
            if prefs.agent_switch_intents.get(&intent.request.operation_id) == Some(intent) {
                prefs
                    .transition_agent_switch(
                        &intent.request.operation_id,
                        Failed,
                        Some(reason.into()),
                    )
                    .map_err(switch_io)?;
            }
            Ok(())
        })?;
        return Ok(false);
    }
    // A source that ended its turn without saving says nothing more by itself.
    if intent.checkpoint_is_overdue(gwt_core::timestamp::UtcTimestamp::now())
        && current_switch_runtime(root, intent, sessions).unwrap_or(false)
    {
        gwt::try_mutate_scheduler_prefs(&path, |prefs| {
            if prefs.agent_switch_intents.get(&intent.request.operation_id) == Some(intent) {
                prefs
                    .transition_agent_switch(
                        &intent.request.operation_id,
                        Failed,
                        Some("The agent finished its turn without saving a checkpoint. Current work is kept; request another switch.".into()),
                    )
                    .map_err(switch_io)?;
            }
            Ok(())
        })?;
        return Ok(false);
    }
    if matches!(intent.stage, Requested | CheckpointVerified) {
        let Some(proof) = intent.runtime_stop.as_ref() else {
            return Ok(false);
        };
        let Some(entry) = entries.iter().find(|entry| {
            entry.monitor_runtime.as_ref().is_some_and(|registration| {
                registration.session_id == proof.session_id
                    && registration.incarnation == proof.runtime_incarnation
                    && registration.window_id == intent.source.window_id
                    && !registration.review_dispatch
            })
        }) else {
            set_switch_reason(
                root,
                intent,
                "Waiting for an exact local activity observation. Current work is kept.",
            )?;
            return Ok(false);
        };
        let revision = checkpoint_input_revision(
            intent.stage,
            intent.source_input_revision,
            entry.handle.ordinary_input_revision(),
        )?;
        let idle_since = source_idle_since(root, intent, sessions)
            .unwrap_or_default()
            .filter(|_| {
                !entry.handle.has_unsent_user_input()
                    && exact_writer_is_current(writers, intent, entry)
            });
        let Some(idle_since) = idle_since else {
            set_switch_reason(
                root,
                intent,
                "Waiting for the current turn to finish. Current work is kept.",
            )?;
            return Ok(false);
        };
        let activity = gwt::scheduler::observe_agent_switch_checkpoint_cwd(
            &proof.execution_identity.worktree_path,
            proof.child_pid,
            proof.child_started_at,
        );
        if !activity.is_clear() {
            if intent
                .save_request_came_too_late(idle_since, gwt_core::timestamp::UtcTimestamp::now())
            {
                give_up_save_request(root, sessions, intent, entry, writers, revision)?;
                return Ok(false);
            }
            set_switch_reason(root, intent, &checkpoint_activity_reason(&activity))?;
            return Ok(false);
        }
        let target_planning = target_issue
            .map(|number| prepare_switch_target(root, intent, number))
            .transpose()
            .inspect_err(|_| *target_waited = true)?;
        let target_dependencies = target_planning
            .as_ref()
            .map_or(&[][..], |(_, dependencies)| dependencies.as_slice());
        let reservation = match Arc::clone(&entry.handle).reserve_input_transaction() {
            Ok(reservation) => reservation,
            Err(_) => {
                set_switch_reason(
                    root,
                    intent,
                    "Waiting for pending terminal input. Current work is kept.",
                )?;
                return Ok(false);
            }
        };
        if intent.stage == Requested {
            #[cfg(all(debug_assertions, feature = "test-gh-guard"))]
            pause_checkpoint_input_for_test(root, intent, "after_reservation", revision, 0)?;
            let submitted = std::cell::Cell::new(false);
            let post_submit_grace = std::cell::Cell::new(None);
            let delivered =
                gwt::cli::execution_state::with_current_active_session_execution_identity_lease(
                    sessions,
                    &proof.execution_identity,
                    || -> io::Result<()> {
                        if !current_switch_runtime(root, intent, sessions).unwrap_or(false)
                            || entry.handle.has_unsent_user_input()
                            || entry.handle.ordinary_input_revision() != Some(revision)
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "Waiting for the current turn and input to settle. Current work is kept.",
                            ));
                        }
                        let (saved, _) = gwt::try_mutate_scheduler_prefs(&path, |prefs| {
                            if prefs.agent_switch_intents.get(&intent.request.operation_id)
                                != Some(intent)
                                || !prefs.agent_switch_source_unchanged(intent, &host)
                                || !prefs.agent_switch_destination_available(root, intent, &host)
                            {
                                return Err(switch_io("Switch changed before checkpoint delivery"));
                            }
                            prefs.transition_agent_switch(&intent.request.operation_id, Checkpointing,
                            Some("Waiting for the source to acknowledge its saved checkpoint…".into())).map_err(switch_io)?;
                            prefs
                                .agent_switch_intents
                                .get_mut(&intent.request.operation_id)
                                .expect("checked switch")
                                .source_input_revision = Some(revision);
                            Ok(())
                        })?;
                        let expected = &saved.agent_switch_intents[&intent.request.operation_id];
                        #[cfg(all(debug_assertions, feature = "test-gh-guard"))]
                        pause_checkpoint_input_for_test(
                            root,
                            expected,
                            "before_body",
                            revision,
                            0,
                        )?;
                        let prompt = checkpoint_prompt(intent);
                        let mut body_committed = false;
                        // Once the full body is accepted, finish its one submit so
                        // cancellation cannot leave a hidden partial next prompt.
                        // The source must read the intent before saving, and a
                        // cancelled intent can never acknowledge or stop anything.
                        let _delivery = super::agent_dispatch::drive_verified_pane_submit(&prompt,
                        reservation.bracketed_paste_enabled(), 1, |bytes| {
                            let submitting = bytes == b"\r";
                            if submitting && body_committed {
                                // Membership and intent changes cannot strand
                                // this accepted body in the same composer. The
                                // exact owner/Session lease remains held, and a
                                // revoked/replaced writer still refuses input.
                                if !exact_writer_is_current(writers, intent, entry) {
                                    return Err("Source writer changed after checkpoint body delivery".into());
                                }
                                return reservation.write_input_authorized(bytes, |commit| {
                                    super::agent_dispatch::with_current_monitor_prompt_input(entry, Some(crate::monitor_duplicate_runtime::HeldMonitorPromptSession::Bound(&proof.execution_identity)), || {
                                        if !exact_writer_is_current(writers, intent, entry) {
                                            return Err(gwt_terminal::TerminalError::PtyIoError { details: "Source writer changed before checkpoint submit".into() });
                                        }
                                        commit(&mut || {})
                                    })
                                })
                                    .map(|()| submitted.set(true))
                                    .map_err(|error| error.to_string());
                            }
                            gwt::try_mutate_scheduler_prefs(&path, |prefs| {
                                if prefs.agent_switch_intents.get(&intent.request.operation_id) != Some(expected)
                                    || !prefs.agent_switch_source_unchanged(expected, &host)
                                    || !exact_writer_is_current(writers, intent, entry) {
                                    return Err(switch_io("Switch cancelled or source changed before checkpoint delivery"));
                                }
                                reservation.write_input_authorized(bytes, |commit| {
                                    super::agent_dispatch::with_current_monitor_prompt_input(entry, Some(crate::monitor_duplicate_runtime::HeldMonitorPromptSession::Bound(&proof.execution_identity)), || {
                                        if !exact_writer_is_current(writers, intent, entry) {
                                            return Err(gwt_terminal::TerminalError::PtyIoError { details: "Source writer changed before checkpoint body".into() });
                                        }
                                        reservation.with_unchanged_ordinary_input(revision, || commit(&mut || {}))
                                    })
                                }).map_err(switch_io)?;
                                body_committed = true;
                                Ok(())
                            }).map_err(|error| error.to_string())?;
                            #[cfg(all(debug_assertions, feature = "test-gh-guard"))]
                            pause_checkpoint_input_for_test(root, expected, "after_body", revision, bytes.len()).map_err(|error| error.to_string())?;
                            Ok(())
                        }, |duration| {
                            if submitted.get() {
                                post_submit_grace.set(Some(duration));
                            } else {
                                std::thread::sleep(duration);
                            }
                        }, || Ok(false)).map_err(switch_io)?;
                        Ok(())
                    },
                );
            #[cfg(all(debug_assertions, feature = "test-gh-guard"))]
            checkpoint_attempt_finished_for_test(
                root,
                intent,
                match &delivered {
                    Ok(Some(Ok(()))) => None,
                    Ok(Some(Err(error))) | Err(error) => Some(error.to_string()),
                    Ok(None) => Some("Source authority changed before checkpoint delivery".into()),
                },
            )?;
            // The immediate provider hook needs the Session lease too. Keep
            // body/CR authorization and the input reservation, but wait for
            // the existing submit grace only after releasing that lease.
            // Preserve the grace even when the outer lease returns an error.
            if let Some(duration) = post_submit_grace.get() {
                std::thread::sleep(duration);
            }
            delivered?.ok_or_else(|| {
                switch_io("Source authority changed before checkpoint delivery")
            })??;
            return Ok(false);
        }
        #[cfg(all(debug_assertions, feature = "test-gh-guard"))]
        pause_checkpoint_input_for_test(root, intent, "before_stop", revision, 0)?;
        // Hold protected input until the captured runtime has actually exited.
        let outcome =
            gwt::cli::execution_state::with_current_active_session_execution_identity_lease(
                sessions,
                &proof.execution_identity,
                || -> io::Result<()> {
                    checkpoint_saved(intent, sessions)?;
                    if target_dependencies
                        .iter()
                        .any(|dependency| !dependency.is_current())
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "Next issue changed after inspection; current work is kept",
                        ));
                    }
                    if !exact_writer_is_current(writers, intent, entry)
                        || !current_switch_runtime(root, intent, sessions).unwrap_or(false)
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "Waiting for a complete idle activity observation; current work is kept",
                        ));
                    }
                    let activity = gwt::scheduler::observe_agent_switch_checkpoint_cwd(
                        &proof.execution_identity.worktree_path,
                        proof.child_pid,
                        proof.child_started_at,
                    );
                    if !activity.is_clear() {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            checkpoint_activity_reason(&activity),
                        ));
                    }
                    reservation.with_unchanged_ordinary_input(revision, || {
                    Ok(gwt::try_mutate_scheduler_prefs(&path, |prefs| {
                        if prefs.agent_switch_intents.get(&intent.request.operation_id) != Some(intent) {
                            return Err(switch_io("Switch changed before stop"));
                        }
                        if target_dependencies.iter().any(|dependency| !dependency.is_current()) {
                            return Err(io::Error::new(io::ErrorKind::WouldBlock,
                                "Next issue changed before stop; current work is kept"));
                        }
                        if let Some((target, _)) = &target_planning {
                            let mut target = target.clone();
                            target.rebase_daemon_driver_prefs(prefs);
                            let reasons = target.agent_switch_target_exclusions(intent);
                            if !reasons.is_empty() {
                                return Err(io::Error::new(io::ErrorKind::WouldBlock, format!("Next issue is no longer ready; current work is kept: {}", reasons.join("; "))));
                            }
                        } else if !prefs.agent_switch_destination_available(root, intent, &host) {
                            return Err(switch_io("Source dependency or eligibility changed before return; current work is kept"));
                        }
                        prefs.transition_agent_switch(&intent.request.operation_id, StoppingCurrent,
                            Some("Current work is saved. Waiting for the previous runtime to exit…".into())).map_err(switch_io)?;
                        let mut monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
                        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
                        if let Some(number) = target_issue {
                            if !monitor.terminal_queue_move(number, 0, &now) {
                                return Err(switch_io("The target is no longer queued; current work is kept"));
                            }
                        }
                        let target = gwt::scheduler::SchedulerStopTarget { issue_number: proof.issue_number,
                            window_id: Some(intent.source.window_id.clone()), claim_id: Some(intent.source.claim_id.clone()),
                            delivery_id: intent.source.assignment.delivery_id.clone() };
                        let stopped = match intent.request.disposition {
                            AgentSwitchDisposition::SwitchToTarget => monitor.stop_only_with_settlement(&target, "Saved checkpoint switch", &now, gwt::SchedulerExecutionSettlement::Active),
                            AgentSwitchDisposition::SaveAndReturn => match &intent.stop {
                                None => monitor.stop_for_save_and_return(&target, &now),
                                // The Project goes on from here when it is started again.
                                Some(stop) if stop.project_deadline_ms.is_some() => {
                                    let stopped = monitor.stop_for_save_and_return(&target, &now);
                                    monitor.terminal_queue_push(&[proof.issue_number], "project stop", &now);
                                    stopped
                                }
                                Some(stop) => {
                                    let saved = intent.checkpoint.as_ref().map_or("", |saved| saved.verified_head.as_str());
                                    monitor.stop_saved_task(&target, stop, saved, &now)
                                }
                            },
                        };
                        if !matches!(stopped, gwt::SchedulerStopOutcome::Stopped { .. }) {
                            return Err(switch_io("Exact source could not be stopped"));
                        }
                        *prefs = monitor.prefs();
                        if !prefs.monitor_runtime_stop_requests.contains(proof) { prefs.monitor_runtime_stop_requests.push(proof.clone()); }
                        Ok(())
                    }).map(|_| entry.handle.revoke_input_generation()))
                }).map_err(switch_io)?
                },
            )?;
        outcome.ok_or_else(|| {
            switch_io("Source execution authority changed; no stop was committed")
        })??;
        let registration = entry
            .monitor_runtime
            .clone()
            .ok_or_else(|| switch_io("Captured runtime registration is absent"))?;
        gwt::monitor_duplicate_runtime::stop_requested_runtimes(
            root,
            &[gwt::monitor_duplicate_runtime::RegisteredMonitorRuntime {
                registration,
                handle: Arc::clone(&entry.handle),
            }],
        )?;
        let exited = gwt::load_scheduler_prefs(&path)?
            .agent_switch_intents
            .get(&intent.request.operation_id)
            .is_some_and(|saved| {
                saved.runtime_stop.as_ref() == Some(proof) && saved.runtime_exit_confirmed
            });
        if !exited || !entry.handle.tree_exit_confirmed() {
            return Err(switch_io(
                "Current work is saved, but the previous runtime's exit is unconfirmed. Continue saved work to check its current state.",
            ));
        }
        drop(reservation);
        retire(AgentSwitchSourceExited {
            operation_id: intent.request.operation_id.clone(),
            proof: proof.clone(),
            pty: Arc::clone(&entry.handle),
        });
        return Ok(true);
    }
    let Some(target_issue) = target_issue else {
        // SaveAndReturn is finalized only by the exact reaped-member
        // release. A census or the stop receipt alone cannot return a slot.
        return Ok(false);
    };
    if intent.stage == StoppingCurrent && intent.runtime_exit_confirmed {
        // Normal admission still chooses the provider and enforces all readiness/claim gates.
        let _ = gwt::agent_names::read_project_roster(root, sessions).map_err(switch_io)?;
        gwt::try_mutate_scheduler_prefs(&path, |prefs| {
            if prefs.agent_switch_intents.get(&intent.request.operation_id) != Some(intent) {
                return Ok(());
            }
            let mut monitor =
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
            if !monitor.terminal_queue_move(
                target_issue,
                0,
                &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            ) {
                return Err(switch_io(
                    "Saved work is paused; the target is no longer queued. Open saved work in Monitor.",
                ));
            }
            *prefs = monitor.prefs();
            prefs
                .transition_agent_switch(
                    &intent.request.operation_id,
                    LaunchingNext,
                    Some("Launching the next planned issue through Issues…".into()),
                )
                .map_err(switch_io)?;
            Ok(())
        })?;
        return Ok(true);
    }
    if intent.stage == LaunchingNext {
        gwt::try_mutate_scheduler_prefs(&path, |prefs| {
            if prefs.agent_switch_intents.get(&intent.request.operation_id) == Some(intent) {
                let member = prefs.agent_roster.as_ref().and_then(|roster| {
                    roster
                        .members
                        .iter()
                        .find(|member| member.agent_member_id == intent.request.member_id)
                });
                let launched = member
                    .and_then(|member| member.assignment.as_ref())
                    .is_some_and(|assignment| {
                        assignment.issue_number == Some(target_issue)
                            && assignment.project_key.as_deref().is_none_or(|key| {
                                prefs.agent_registry_project_key.as_deref() == Some(key)
                            })
                            && assignment.session_id.is_some()
                            && assignment.session_id != intent.source.assignment.session_id
                    })
                    && prefs
                        .launch_confirmations
                        .get(&target_issue)
                        .is_some_and(|confirmation| {
                            prefs.launch_bindings.get(&confirmation.window_id)
                                == Some(&target_issue)
                                && prefs.launched_issues.iter().any(|launch| {
                                    launch.issue_number == target_issue
                                        && launch.window_id == confirmation.window_id
                                })
                        });
                if launched {
                    prefs.transition_agent_switch(&intent.request.operation_id, Completed, Some("The same member is working on the next issue. Previous work is saved in Monitor.".into())).map_err(switch_io)?;
                } else if prefs
                    .failed_issues
                    .iter()
                    .any(|failure| failure.issue_number == target_issue)
                {
                    prefs.transition_agent_switch(&intent.request.operation_id, Unknown, Some("The next issue could not start. Previous work is saved; resume it from Monitor.".into())).map_err(switch_io)?;
                }
            }
            Ok(())
        })?;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launching_next_requires_the_new_assignment_to_belong_to_this_project() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let a_root = temp.path().join("project-a");
        let b_root = temp.path().join("project-b");
        std::fs::create_dir_all(&a_root).unwrap();
        std::fs::create_dir_all(&b_root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = gwt::agent_names::read_project_roster(&a_root, &sessions).unwrap();
        gwt::agent_names::read_project_roster(&b_root, &sessions).unwrap();
        let member_id = roster.members[0].agent_member_id.clone();
        let a_key = gwt_core::paths::project_scope_hash(&a_root).to_string();
        let b_key = gwt_core::paths::project_scope_hash(&b_root).to_string();
        let a_path = gwt::scheduler_prefs_path_for_repo_path(&a_root);
        let b_path = gwt::scheduler_prefs_path_for_repo_path(&b_root);
        let operation = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let host = gwt::process::current_hostname();
        let mut assignment: gwt::agent_names::AgentMemberAssignment =
            serde_json::from_value(serde_json::json!({
            "reservation_id":"next-reservation", "session_id":"new-session",
            "project_key":b_key, "issue_number":42, "spec_number":null,
            "delivery_id":"next-delivery", "host_id":host,
            "host_pid":std::process::id(), "host_started_at":1
            }))
            .unwrap();
        gwt::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].assignment = Some(assignment.clone());
            Ok(())
        })
        .unwrap();
        let intent: AgentSwitchIntent = serde_json::from_value(serde_json::json!({
            "request":{"operation_id":operation,"member_id":member_id,
                "expected_roster_revision":roster.revision,"target_issue_number":42},
            "source":{"assignment":{"reservation_id":"old-reservation",
                "session_id":"old-session", "project_key":a_key, "issue_number":41,
                "spec_number":null,"delivery_id":"old-delivery","host_id":host,
                "host_pid":std::process::id(),"host_started_at":1},
                "window_id":"old-window","claim_id":"old-claim",
                "confirmation":{"window_id":"old-window","claim_id":"old-claim",
                    "delivery_id":"old-delivery","confirmed_at":"2026-10-31T00:00:00Z"}},
            "stage":"launching_next", "runtime_exit_confirmed":true,
            "checkpoint":{"verified_head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "work_id":"saved-work","board_entry_id":"handoff"}
        }))
        .unwrap();
        gwt::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs
                .agent_switch_intents
                .insert(operation.into(), intent.clone());
            prefs.launch_confirmations.insert(
                42,
                serde_json::from_value(serde_json::json!({
                    "window_id":"next-window","claim_id":"next-claim",
                    "delivery_id":"next-delivery","confirmed_at":"2026-10-31T00:00:00Z"
                }))
                .unwrap(),
            );
            prefs.launch_bindings.insert("next-window".into(), 42);
            prefs.launched_issues.push(gwt::SchedulerLaunchedIssue {
                issue_number: 42,
                window_id: "next-window".into(),
            });
            Ok(())
        })
        .unwrap();
        let writers = Arc::new(RwLock::new(HashMap::new()));
        drive_switch(
            &a_root,
            &sessions,
            &intent,
            &[],
            &writers,
            &mut false,
            |_| panic!("LaunchingNext does not retire a runtime"),
        )
        .unwrap();
        let pending = gwt::load_scheduler_prefs(&a_path).unwrap();
        assert_eq!(
            pending.agent_switch_intents[operation].stage,
            AgentSwitchStage::LaunchingNext,
            "a same-number assignment in project B cannot complete project A's switch"
        );
        assert!(pending.agent_roster.unwrap().members[0]
            .assignment
            .is_none());
        assert_eq!(
            gwt::load_scheduler_prefs(&b_path)
                .unwrap()
                .agent_roster
                .unwrap()
                .members[0]
                .assignment,
            Some(assignment.clone()),
            "project A's switch leaves project B's assignment untouched"
        );
        // Assign the same Session/number in project A's own projection. Its
        // already-confirmed launch can now legitimately complete the switch.
        gwt::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].assignment = None;
            Ok(())
        })
        .unwrap();
        assignment.project_key = Some(a_key.clone());
        gwt::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].assignment = Some(assignment.clone());
            Ok(())
        })
        .unwrap();
        drive_switch(
            &a_root,
            &sessions,
            &intent,
            &[],
            &writers,
            &mut false,
            |_| panic!("LaunchingNext does not retire a runtime"),
        )
        .unwrap();
        assert_eq!(
            gwt::load_scheduler_prefs(&a_path)
                .unwrap()
                .agent_switch_intents[operation]
                .stage,
            AgentSwitchStage::Completed
        );
    }

    #[test]
    fn an_exact_live_host_is_not_an_abandoned_switch_request() {
        let pid = std::process::id();
        let started = gwt::process::host_process_start_time(pid).expect("own process identity");
        assert!(!switch_host_was_replaced(pid, started));
        assert!(switch_host_was_replaced(pid, started.wrapping_add(1)));
    }

    #[test]
    fn checkpoint_rejects_a_user_submit_between_ack_and_stop() {
        assert!(
            checkpoint_input_revision(AgentSwitchStage::CheckpointVerified, Some(7), Some(8))
                .is_err()
        );
        assert!(
            checkpoint_input_revision(AgentSwitchStage::CheckpointVerified, None, Some(8)).is_err()
        );
        assert_eq!(
            checkpoint_input_revision(AgentSwitchStage::CheckpointVerified, Some(7), Some(7))
                .unwrap(),
            7
        );
        assert_eq!(
            checkpoint_input_revision(AgentSwitchStage::Requested, None, Some(7)).unwrap(),
            7
        );
    }
}
