//! Monitor implementation runtime reconciliation, independent of GUI dispatch.

use crate::cli::execution_state::{
    diagnose_owner, monitor_runtime_uncertainty_affects_issue, stop_monitor_duplicate,
    ExecutionControlStatus, ExecutionOwnerKey, ExecutionOwnerKind, MonitorDuplicateRuntimeProof,
    MonitorDuplicateStopOutcome,
};
use gwt_terminal::PtyHandle;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Captured with the PTY registration, never resolved later by a reused window id.
#[derive(Clone)]
pub struct MonitorRuntimeRegistration {
    pub window_id: String,
    pub session_id: String,
    pub issue_number: u64,
    pub worktree_path: PathBuf,
    pub project_root: PathBuf,
    pub sessions_dir: PathBuf,
    pub incarnation: u64,
    pub review_dispatch: bool,
}

#[derive(Clone)]
pub struct RegisteredMonitorRuntime {
    pub registration: MonitorRuntimeRegistration,
    pub handle: Arc<PtyHandle>,
}

/// The matching Session exclusion already held by a prompt's caller. These
/// snapshots identify that existing exclusion; they grant no execution authority.
#[derive(Clone, Copy)]
pub enum HeldMonitorPromptSession<'a> {
    Bound(&'a gwt_agent::SessionExecutionIdentity),
    Unbound(&'a gwt_agent::Session),
}

/// Fence an explicit prompt at its existing protected input commit.
pub(crate) fn with_monitor_prompt_acceptance<T>(
    registration: &MonitorRuntimeRegistration,
    child_pid: u32,
    held_session: Option<HeldMonitorPromptSession<'_>>,
    commit: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    gwt_agent::validate_session_id_path_component(&registration.session_id)
        .map_err(io::Error::other)?;
    let accept = |session: &gwt_agent::Session| {
        let identity =
            gwt_agent::SessionExecutionIdentity::from_session(session).map_err(io::Error::other)?;
        if registration.review_dispatch
            || session.id != registration.session_id
            || session.linked_issue_number != Some(registration.issue_number)
            || dunce::canonicalize(&session.worktree_path)?
                != dunce::canonicalize(&registration.worktree_path)?
        {
            return Err(io::Error::other("Monitor prompt Session identity changed"));
        }
        let matches_held = match held_session {
            Some(HeldMonitorPromptSession::Bound(expected)) => identity.as_ref() == Some(expected),
            Some(HeldMonitorPromptSession::Unbound(expected)) => {
                identity.is_none()
                    && expected.execution_binding.is_none()
                    && session.id == expected.id
                    && session.created_at == expected.created_at
                    && session.worktree_path == expected.worktree_path
                    && session.agent_id == expected.agent_id
                    && session.exact_resume_session_id() == expected.exact_resume_session_id()
            }
            None => true,
        };
        if !matches_held {
            return Err(io::Error::other("Monitor prompt held Session changed"));
        }
        let Some(identity) = identity else {
            // Existing degraded Resume remains input-capable. Without a bound
            // execution identity it cannot authorize Switch, so no fence is needed.
            return commit();
        };
        if identity.execution_binding.owner_number != registration.issue_number {
            return Err(io::Error::other("Monitor prompt execution owner changed"));
        }
        let path = gwt_agent::runtime_state_path(&registration.sessions_dir, &session.id);
        {
            let _writer = gwt_agent::session::runtime_writer_lease(&path)?;
            let _publication = gwt_agent::session::runtime_publication_lease(&path)?;
            let bytes = std::fs::read(&path)?;
            let runtime: gwt_agent::SessionRuntimeState = serde_json::from_slice(&bytes)?;
            if registration.incarnation == 0
                || child_pid == 0
                || runtime.execution_identity.as_ref() != Some(&identity)
                || runtime.runtime_incarnation != Some(registration.incarnation)
                || runtime.host_started_at.is_none()
                || runtime.host_started_at
                    != crate::process::host_process_start_time(std::process::id())
                || runtime.child_pid != Some(child_pid)
                || runtime.child_started_at.is_none()
                || runtime.child_started_at != crate::process::host_process_start_time(child_pid)
                || matches!(
                    runtime.status,
                    gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
                )
            {
                return Err(io::Error::other("Monitor prompt runtime identity changed"));
            }
            if runtime.current_hook_event.is_some() {
                // Retain every historical/status/native field, including unknown
                // fields. A stale hook receipt cannot restore the removed current.
                let mut value: serde_json::Value = serde_json::from_slice(&bytes)?;
                value
                    .as_object_mut()
                    .ok_or_else(|| io::Error::other("Monitor prompt runtime is not an object"))?
                    .remove("current_hook_event");
                gwt_github::cache::write_atomic_with_durability(
                    &path,
                    &serde_json::to_vec_pretty(&value)?,
                    gwt_github::cache::Durability::RenameOnly,
                )?;
            }
        }
        // Never carry writer/publication locks into input-state or physical I/O.
        // Failure after invalidation keeps current unknown; it is not restored.
        gwt_core::operation_deadline::ensure_remaining("Monitor prompt input")?;
        commit()
    };
    if held_session.is_some() {
        // These callers are inside their exact owner/Session transaction and
        // pass its matching snapshot explicitly. Do not infer a path from TLS.
        let session = gwt_agent::Session::load(
            &registration
                .sessions_dir
                .join(format!("{}.toml", registration.session_id)),
        )?;
        accept(&session)
    } else {
        gwt_agent::with_session_lease(&registration.sessions_dir, &registration.session_id, accept)
    }
}

/// Capture a live holder's complete runtime identity before revoking its launch.
/// No OS process is signalled here; the owning host uses its retained PTY later.
#[doc(hidden)]
pub fn capture_stop_request(
    project_root: &Path,
    issue_number: u64,
    window_id: &str,
    expected_session_id: Option<&str>,
    requested_at: &str,
) -> io::Result<Option<crate::scheduler::SchedulerRuntimeStopRequest>> {
    let Some(hold) =
        crate::cli::execution_state::owner_generation_hold_for_project(project_root, issue_number)?
    else {
        return Ok(None);
    };
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let session = match gwt_agent::Session::load(
        &sessions_dir.join(format!("{}.toml", hold.holder_session_id)),
    ) {
        Ok(session) => session,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(execution_identity) =
        gwt_agent::SessionExecutionIdentity::from_session(&session).map_err(io::Error::other)?
    else {
        return Ok(None);
    };
    let binding = &execution_identity.execution_binding;
    let kind = match binding.owner_kind.as_str() {
        "issue" => ExecutionOwnerKind::Issue,
        "spec" => ExecutionOwnerKind::Spec,
        _ => return Err(io::Error::other("holder execution owner kind is invalid")),
    };
    if session.linked_issue_number != Some(issue_number)
        || binding.owner_number != issue_number
        || binding.identity.generation_id != hold.generation_id
        || expected_session_id.is_some_and(|expected| expected != session.id)
        || !crate::cli::execution_state::session_binding_authorizes_current_lifecycle_descendant(
            &session.worktree_path,
            ExecutionOwnerKey {
                kind,
                number: issue_number,
            },
            &session.id,
            &binding.identity,
        )?
    {
        return Err(io::Error::other(
            "current holder execution binding changed before stop",
        ));
    }
    let inventory = crate::session_inventory::observe_session(&session, &sessions_dir);
    let mut candidates = inventory.sessions.iter();
    let Some(observed) = candidates.next() else {
        if inventory.uncertainties.is_empty() {
            return Ok(None);
        }
        return Err(io::Error::other(
            "live holder runtime identity is uncertain",
        ));
    };
    if candidates.next().is_some() || !inventory.uncertainties.is_empty() {
        return Err(io::Error::other(
            "live holder runtime identity is ambiguous",
        ));
    }
    let runtime = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(
        &sessions_dir,
        observed.host_pid,
        &session.id,
    ))?;
    let host_started_at = runtime
        .host_started_at
        .filter(|start| Some(*start) == crate::process::host_process_start_time(observed.host_pid));
    let runtime_incarnation = runtime
        .runtime_incarnation
        .filter(|incarnation| *incarnation != 0);
    if runtime.execution_identity.as_ref() != Some(&execution_identity)
        || runtime.child_pid != Some(observed.child_pid)
        || runtime.child_started_at != Some(observed.child_started_at)
    {
        return Err(io::Error::other(
            "live holder runtime identity changed before stop",
        ));
    }
    let (Some(host_started_at), Some(runtime_incarnation)) = (host_started_at, runtime_incarnation)
    else {
        return Err(io::Error::other(
            "live holder runtime lacks exact process identity",
        ));
    };
    Ok(Some(crate::scheduler::SchedulerRuntimeStopRequest {
        issue_number,
        window_id: window_id.into(),
        session_id: session.id,
        execution_identity,
        host_pid: observed.host_pid,
        host_started_at,
        runtime_incarnation,
        child_pid: observed.child_pid,
        child_started_at: observed.child_started_at,
        requested_at: requested_at.into(),
    }))
}

/// The host owns the handles; this worker only retains exact captured references.
/// No client connection, canvas snapshot or GUI event dispatch is needed.
pub struct MonitorRuntimeReconciler {
    stop: std::sync::mpsc::Sender<WorkerCommand>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[derive(Clone)]
pub(crate) struct MonitorRuntimeScan(std::sync::mpsc::Sender<WorkerCommand>);

enum WorkerCommand {
    Stop,
    Reconcile {
        deadline: std::time::Instant,
        done: std::sync::mpsc::Sender<io::Result<()>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    Pause {
        ready: std::sync::mpsc::Sender<()>,
        resume: std::sync::mpsc::Receiver<()>,
    },
}

impl MonitorRuntimeReconciler {
    pub(crate) fn scan_trigger(&self) -> MonitorRuntimeScan {
        MonitorRuntimeScan(self.stop.clone())
    }
}

impl MonitorRuntimeScan {
    pub(crate) fn reconcile_closed_slots(&self, prefs: &crate::SchedulerPrefs) -> io::Result<bool> {
        let has_closed_slot = prefs.monitor_runtime_counts.values().any(|census| {
            census.host_pid == std::process::id()
                && census
                    .counts
                    .keys()
                    .any(|&number| is_confirmed_closed(prefs, number))
        });
        if !has_closed_slot {
            return Ok(false);
        }
        self.publish_current_census()?;
        Ok(true)
    }

    /// Publish the host census now and wait until that pass commits. An error
    /// means that the stored census is still the old one.
    ///
    /// The worker otherwise wakes on a 5s timeout. A close that has already
    /// reaped its child still occupies an active slot until the next pass,
    /// because a stale physical count remains after the logical launch is gone.
    pub(crate) fn publish_current_census(&self) -> io::Result<()> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let deadline =
            gwt_core::operation_deadline::current().map_or(deadline, |at| at.min(deadline));
        let (done, completed) = std::sync::mpsc::channel();
        self.0
            .send(WorkerCommand::Reconcile { deadline, done })
            .map_err(|_| {
                io::Error::new(io::ErrorKind::BrokenPipe, "Monitor runtime worker stopped")
            })?;
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        completed.recv_timeout(remaining).map_err(|error| {
            let kind = match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
                std::sync::mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
            };
            io::Error::new(
                kind,
                "Monitor runtime reconciliation did not finish before the scan",
            )
        })?
    }
}

#[cfg(any(test, feature = "test-gh-guard"))]
#[derive(Clone)]
pub(crate) struct TestReconcilerControl(std::sync::mpsc::Sender<WorkerCommand>);

/// Holds the fixture's actual reconciliation worker between completed passes.
#[cfg(any(test, feature = "test-gh-guard"))]
pub struct RuntimeReconciliationPause {
    resume: std::sync::mpsc::Sender<()>,
}

#[cfg(any(test, feature = "test-gh-guard"))]
impl Drop for RuntimeReconciliationPause {
    fn drop(&mut self) {
        let _ = self.resume.send(());
    }
}

#[cfg(any(test, feature = "test-gh-guard"))]
impl TestReconcilerControl {
    pub(crate) fn pause(&self) -> io::Result<RuntimeReconciliationPause> {
        let (ready, ready_receiver) = std::sync::mpsc::channel();
        let (resume, resume_receiver) = std::sync::mpsc::channel();
        // Release the worker on every failed ACK path, including unwinding.
        let pause = RuntimeReconciliationPause { resume };
        self.0
            .send(WorkerCommand::Pause {
                ready,
                resume: resume_receiver,
            })
            .map_err(|_| {
                io::Error::new(io::ErrorKind::BrokenPipe, "reconciliation worker stopped")
            })?;
        ready_receiver
            // test-hygiene: allow-wall-clock-deadline Bound the fixture's actual worker ACK, rather than deciding success from elapsed time.
            .recv_timeout(gwt_core::deadline_budget::HANG_GUARD)
            .map_err(|error| {
                let kind = match error {
                    std::sync::mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
                    std::sync::mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
                };
                io::Error::new(kind, format!("reconciliation pause ACK failed: {error}"))
            })?;
        Ok(pause)
    }
}

#[cfg(any(test, feature = "test-gh-guard"))]
impl MonitorRuntimeReconciler {
    pub(crate) fn test_control(&self) -> TestReconcilerControl {
        TestReconcilerControl(self.stop.clone())
    }
}

impl Drop for MonitorRuntimeReconciler {
    fn drop(&mut self) {
        let _ = self.stop.send(WorkerCommand::Stop);
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                tracing::error!(target: "gwt.monitor.runtime", "Monitor runtime reconciliation worker failed during owner drain");
            }
        }
    }
}

pub fn spawn(
    project_root: PathBuf,
    sessions_dir: PathBuf,
    snapshot: impl Fn() -> Option<Vec<RegisteredMonitorRuntime>> + Send + 'static,
) -> io::Result<MonitorRuntimeReconciler> {
    let (stop, stopped) = std::sync::mpsc::channel();
    #[cfg(any(test, feature = "test-gh-guard"))]
    let home = gwt_core::test_support::gwt_home_override();
    let worker = std::thread::Builder::new()
        .name("gwt-monitor-runtime".into())
        .spawn(move || {
            #[cfg(any(test, feature = "test-gh-guard"))]
            let _home = home
                .as_ref()
                .map(gwt_core::test_support::ScopedGwtHome::set);
            let mut retained = BTreeMap::new();
            let projects = BTreeMap::from([(project_root, sessions_dir)]);
            loop {
                let (draining, request) = match stopped.recv_timeout(Duration::from_secs(5)) {
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (false, None),
                    Ok(WorkerCommand::Stop)
                    | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (true, None),
                    Ok(WorkerCommand::Reconcile { deadline, done }) => {
                        (false, Some((deadline, done)))
                    }
                    #[cfg(any(test, feature = "test-gh-guard"))]
                    Ok(WorkerCommand::Pause { ready, resume }) => {
                        // Receiving here proves the preceding reconciliation,
                        // including its prefs transaction, has completed.
                        let _ = ready.send(());
                        let _ = resume.recv();
                        continue;
                    }
                };
                let _deadline = request.as_ref().map(|(deadline, _)| {
                    gwt_core::operation_deadline::ScopedOperationDeadline::enter(*deadline)
                });
                let published = if let Some(current) = snapshot() {
                    for entry in current {
                        let registration = &entry.registration;
                        retained.insert(
                            (registration.window_id.clone(), registration.incarnation),
                            entry,
                        );
                    }
                    reconcile_retained_projects(&projects, &mut retained)
                } else {
                    Err(io::Error::other("Monitor runtime registry is unavailable"))
                };
                if let Some((_, done)) = request {
                    let _ = done.send(published);
                }
                if draining {
                    break;
                }
            }
        })?;
    Ok(MonitorRuntimeReconciler {
        stop,
        worker: Some(worker),
    })
}

fn reconcile_retained_projects(
    projects: &BTreeMap<PathBuf, PathBuf>,
    retained: &mut BTreeMap<(String, u64), RegisteredMonitorRuntime>,
) -> io::Result<()> {
    let published = reconcile_projects(projects, &retained.values().cloned().collect::<Vec<_>>());
    // A reaped leader can still own descendants. Process requests before
    // pruning, and release each captured group/Job before discarding its handle.
    retained.retain(|_, entry| {
        if !matches!(entry.handle.try_wait(), Ok(Some(_))) {
            return true;
        }
        match crate::session_finalizer::kill_and_reap(
            &entry.handle,
            &entry.registration.window_id,
        ) {
            Ok(true) => false,
            result => {
                tracing::warn!(target: "gwt.monitor.runtime", window_id = %entry.registration.window_id, ?result, "retaining captured PTY until tree cleanup completes");
                true
            }
        }
    });
    published
}

// Project roots can be separate worktrees of one repository. Their prefs and
// host census key are shared, so publish one complete census per prefs path.
/// An error is a census that was not stored. A duplicate that could not be
/// settled afterwards is only logged: the next pass looks at it again.
fn reconcile_projects(
    projects: &BTreeMap<PathBuf, PathBuf>,
    entries: &[RegisteredMonitorRuntime],
) -> io::Result<()> {
    let mut repositories = BTreeMap::new();
    for (root, sessions) in projects {
        repositories
            .entry(crate::scheduler_prefs_path_for_repo_path(root))
            .or_insert((root, sessions));
    }
    let mut censuses = BTreeMap::new();
    let mut unpublished = None;
    for (prefs_path, (project, sessions)) in repositories {
        let entries = entries
            .iter()
            .filter(|entry| {
                crate::scheduler_prefs_path_for_repo_path(&entry.registration.project_root)
                    == prefs_path
            })
            .cloned()
            .collect::<Vec<_>>();
        // Empty hosts still release dead-host accounting, but have no
        // captured runtime that could consume a machine-wide census.
        let inventory = (!entries.is_empty()).then(|| {
            censuses
                .entry(sessions)
                .or_insert_with(|| {
                    crate::session_inventory::ProjectSessionCensus::capture(sessions)
                })
                .observe(project)
        });
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + Duration::from_secs(5),
        );
        let warn = |error: &io::Error| {
            tracing::warn!(target: "gwt.monitor.runtime", project = %project.display(), %error, "runtime reconciliation failed; retaining unknown authority");
        };
        let census = match &inventory {
            Some(_) => publish_project_census(project, sessions, &entries).map(Some),
            None => publish_counts(project, &entries).map(|_| None),
        };
        match (census, &inventory) {
            (Ok(Some(census)), Some(inventory)) => {
                if let Err(error) =
                    settle_duplicate_runtimes(project, sessions, &entries, inventory, &census)
                {
                    warn(&error);
                }
            }
            (Ok(_), _) => {}
            (Err(error), _) => {
                warn(&error);
                unpublished.get_or_insert(error);
            }
        }
    }
    unpublished.map_or(Ok(()), Err)
}

fn counts(entries: &[RegisteredMonitorRuntime]) -> BTreeMap<u64, usize> {
    let mut counts = BTreeMap::new();
    for entry in entries
        .iter()
        .filter(|entry| !entry.registration.review_dispatch)
    {
        if !entry.handle.tree_exit_confirmed() {
            *counts.entry(entry.registration.issue_number).or_default() += 1;
        }
    }
    counts
}

fn publish_counts(
    project_root: &Path,
    entries: &[RegisteredMonitorRuntime],
) -> io::Result<BTreeMap<u64, usize>> {
    let host_pid = std::process::id();
    let host_started_at = crate::process::host_process_start_time(host_pid)
        .ok_or_else(|| io::Error::other("Monitor host process identity unavailable"))?;
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    let record = |prefs: &mut crate::SchedulerPrefs| -> io::Result<()> {
        let dead_hosts = prefs
            .monitor_runtime_counts
            .values()
            .filter(|snapshot| {
                (!snapshot.counts.is_empty() || !snapshot.windows.is_empty())
                    && (crate::process::host_process_start_time(snapshot.host_pid)
                        .is_some_and(|started| started != snapshot.host_started_at)
                        || !crate::process::is_host_process_alive(snapshot.host_pid))
            })
            .map(|snapshot| {
                // Nobody else writes for a dead host, so its last stamp must
                // not outlive it when the clock was set back.
                let ended = crate::scheduler::stamp_after(&snapshot.observed_at, &now);
                (snapshot.host_pid, snapshot.host_started_at, ended)
            })
            .collect::<Vec<_>>();
        let counts = counts(entries);
        let windows = entries
            .iter()
            .filter(|entry| {
                !entry.registration.review_dispatch && !entry.handle.tree_exit_confirmed()
            })
            .map(|entry| {
                (
                    entry.registration.window_id.clone(),
                    entry.registration.issue_number,
                )
            })
            .collect();
        let previous = prefs
            .monitor_runtime_counts
            .get(&format!("{host_pid}:{host_started_at}"));
        let unchanged = previous
            .is_some_and(|previous| previous.counts == counts && previous.windows == windows);
        let observed_at = previous
            .filter(|previous| {
                crate::scheduler::stamped_before_the_clock_went_back(&previous.observed_at, &now)
            })
            .map_or_else(
                || now.clone(),
                |previous| crate::scheduler::stamp_after(&previous.observed_at, &now),
            );
        // observed_at is an ordering fence, not a heartbeat. Preserve it
        // until membership changes; claim deadlines remain separate updates.
        if dead_hosts.is_empty() && unchanged {
            return Ok(());
        }
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        for (pid, started, ended) in dead_hosts {
            monitor.record_monitor_runtime_counts(pid, started, BTreeMap::new(), ended);
        }
        if !unchanged {
            monitor.record_monitor_runtime_windows(
                host_pid,
                host_started_at,
                counts,
                windows,
                observed_at,
            );
        }
        *prefs = monitor.prefs();
        Ok(())
    };
    let prefs = match committed_census_without_change(&path, &record) {
        Some(prefs) => prefs,
        None => crate::try_mutate_scheduler_prefs(&path, record)?.0,
    };
    let mut complete_counts = BTreeMap::new();
    for host in prefs.monitor_runtime_counts.values() {
        for (&issue, &count) in &host.counts {
            *complete_counts.entry(issue).or_default() += count;
        }
    }
    Ok(complete_counts)
}

/// The committed preferences, when a census transaction would leave them as
/// they are. Opening that transaction decodes the whole Agent registry, which
/// this five-second cadence must not pay for an unchanged census. Anything the
/// read cannot settle — a legacy store, a mirror to repair, a write awaiting
/// its durability confirmation, an error — is left to the transaction itself.
fn committed_census_without_change(
    path: &Path,
    record: &impl Fn(&mut crate::SchedulerPrefs) -> io::Result<()>,
) -> Option<crate::SchedulerPrefs> {
    let committed = crate::scheduler::load_settled_scheduler_prefs(path)?;
    // Exactly what the transaction applies before it decides whether to save.
    let mut next = committed.clone();
    record(&mut next).ok()?;
    crate::agent_names::synchronize_roster_capacity(&mut next, path).ok()?;
    (next == committed).then_some(committed)
}

fn park(project_root: &Path, issue_number: u64, reason: &str) -> io::Result<()> {
    crate::try_mutate_scheduler_prefs(
        &crate::scheduler_prefs_path_for_repo_path(project_root),
        |prefs| {
            let mut monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
            let mut message = format!(
                "duplicate Monitor runtimes: {reason}; no automatic stop (Issue #4466 AC-5)"
            );
            // Issue #5132: parking clears the binding, so record which window
            // held it and keep that record while the same facts are re-observed.
            match prefs
                .launched_issues
                .iter()
                .find(|launched| launched.issue_number == issue_number)
            {
                Some(bound) => {
                    message.push_str(&format!(
                        "; Monitor binding before park: {}",
                        bound.window_id
                    ));
                }
                None if monitor.agent_status().needs_human.contains(&issue_number)
                    && prefs.failed_issues.iter().any(|failed| {
                        failed.issue_number == issue_number && failed.message.starts_with(&message)
                    }) =>
                {
                    return Ok(());
                }
                None => {}
            }
            monitor.escalate_to_needs_human(
                issue_number,
                crate::scheduler::NeedsHumanKind::UserChoiceRequired,
                message,
            );
            *prefs = monitor.prefs();
            Ok(())
        },
    )?;
    Ok(())
}

fn runtime_proof(entry: &RegisteredMonitorRuntime) -> io::Result<MonitorDuplicateRuntimeProof> {
    let registration = &entry.registration;
    let session = gwt_agent::Session::load(
        &registration
            .sessions_dir
            .join(format!("{}.toml", registration.session_id)),
    )?;
    let runtime = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(
        &registration.sessions_dir,
        std::process::id(),
        &registration.session_id,
    ))?;
    if session.id != registration.session_id
        || session.linked_issue_number != Some(registration.issue_number)
        || dunce::canonicalize(&session.worktree_path)?
            != dunce::canonicalize(&registration.worktree_path)?
        || runtime.runtime_incarnation != Some(registration.incarnation)
        || runtime.child_pid.is_none()
        || runtime.child_pid != entry.handle.process_id()
    {
        return Err(io::Error::other(
            "captured PTY Session/runtime identity changed",
        ));
    }
    Ok(MonitorDuplicateRuntimeProof {
        session,
        host_pid: std::process::id(),
        runtime,
    })
}

/// A stop that waits for one exact process still means that process after its
/// agent went on in another generation. `runtime` is the record of the process,
/// which names `current` now. A saved agent switch checks its own proof and
/// keeps it.
pub(crate) fn carry_stop_requests(
    project_root: &Path,
    current: &gwt_agent::SessionExecutionIdentity,
    runtime: &gwt_agent::SessionRuntimeState,
) -> io::Result<()> {
    let names_this_process = |request: &crate::scheduler::SchedulerRuntimeStopRequest| {
        let then = gwt_agent::SessionRuntimeState {
            execution_identity: Some(request.execution_identity.clone()),
            ..runtime.clone()
        };
        request.matches_runtime(&current.session_id, std::process::id(), &then)
    };
    let missing = |prefs: &crate::SchedulerPrefs| {
        let mut missing = Vec::new();
        for request in &prefs.monitor_runtime_stop_requests {
            if request.execution_identity == *current
                || !names_this_process(request)
                || prefs
                    .agent_switch_intents
                    .values()
                    .any(|intent| intent.runtime_stop.as_ref() == Some(request))
            {
                continue;
            }
            let carried = crate::scheduler::SchedulerRuntimeStopRequest {
                execution_identity: current.clone(),
                ..request.clone()
            };
            if !prefs.monitor_runtime_stop_requests.contains(&carried)
                && !missing.contains(&carried)
            {
                missing.push(carried);
            }
        }
        missing
    };
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    if missing(&crate::load_scheduler_prefs(&path)?).is_empty() {
        return Ok(());
    }
    crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let mut missing = missing(prefs);
        prefs.monitor_runtime_stop_requests.append(&mut missing);
        Ok(())
    })
    .map(|_| ())
}

#[doc(hidden)]
pub fn stop_requested_runtimes(
    project_root: &Path,
    entries: &[RegisteredMonitorRuntime],
) -> io::Result<bool> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))?;
    apply_requested_runtime_stops(project_root, entries, &prefs.monitor_runtime_stop_requests)
}

fn apply_requested_runtime_stops(
    project_root: &Path,
    entries: &[RegisteredMonitorRuntime],
    requests: &[crate::scheduler::SchedulerRuntimeStopRequest],
) -> io::Result<bool> {
    let mut refresh_inventory = false;
    for entry in entries
        .iter()
        .filter(|entry| !entry.registration.review_dispatch)
    {
        let registration = &entry.registration;
        for request in requests.iter().filter(|request| {
            request.issue_number == registration.issue_number
                && request.session_id == registration.session_id
                && request.host_pid == std::process::id()
                && request.runtime_incarnation == registration.incarnation
        }) {
            let proof = match runtime_proof(entry) {
                Ok(proof) => proof,
                Err(error) => {
                    tracing::warn!(target: "gwt.monitor.runtime", session_id = %registration.session_id, %error, "retaining runtime whose exact stop proof is unavailable");
                    continue;
                }
            };
            if !request.matches_runtime(&proof.session.id, proof.host_pid, &proof.runtime) {
                continue;
            }
            // A terminal sidecar proves only that the leader ended. Recheck
            // the full captured identity under the owner/Session lease before
            // cleaning its tree, including when the leader was already reaped.
            let result = crate::cli::execution_state::with_current_runtime_cleanup_session_execution_identity_lease(
                &registration.sessions_dir,
                &request.execution_identity,
                || {
                    let proof = runtime_proof(entry)?;
                    if !request.matches_runtime(&proof.session.id, proof.host_pid, &proof.runtime) {
                        return Ok(false);
                    }
                    // A failed teardown or persistence can still change liveness.
                    refresh_inventory = true;
                    if !crate::session_finalizer::kill_and_reap(&entry.handle, &registration.window_id)? {
                        return Err(io::Error::other("captured runtime tree did not finish teardown"));
                    }
                    if !gwt_agent::persist_session_terminal_status_if_execution_identity_matches_under_lease(
                        &registration.sessions_dir,
                        &request.execution_identity,
                        request.runtime_incarnation,
                        gwt_agent::AgentStatus::Stopped,
                    )? || !gwt_agent::persist_session_restore_window_on_startup_if_execution_identity_matches_under_lease(
                        &registration.sessions_dir,
                        &request.execution_identity,
                        false,
                    )? {
                        return Err(io::Error::other("captured runtime Session changed before stop persistence"));
                    }
                    Ok(true)
                },
            ).and_then(|result| result.transpose());
            match result {
                Ok(Some(true)) => {
                    // This receipt is written only after the exact captured
                    // process tree was reaped and its terminal Session saved.
                    crate::try_mutate_scheduler_prefs(
                        &crate::scheduler_prefs_path_for_repo_path(project_root),
                        |prefs| {
                            for intent in prefs.agent_switch_intents.values_mut() {
                                if intent.accepts_runtime_exit_receipt()
                                    && intent.runtime_stop.as_ref() == Some(request)
                                    && intent.checkpoint.is_some()
                                {
                                    intent.runtime_exit_confirmed = true;
                                }
                            }
                            Ok(())
                        },
                    )?;
                    break;
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(target: "gwt.monitor.runtime", session_id = %registration.session_id, window_id = %registration.window_id, %error, "runtime stop did not complete; retaining captured runtime and continuing reconciliation");
                    break;
                }
            }
        }
    }
    Ok(refresh_inventory)
}

fn is_confirmed_closed(prefs: &crate::SchedulerPrefs, number: u64) -> bool {
    use crate::scheduler::{IssueClosureEvidence, IssueClosureState};
    prefs.closure_records.iter().any(|record| {
        record.issue_number == number
            && record.state == IssueClosureState::Closed
            && record.evidence != IssueClosureEvidence::CompleteLiveAbsence
    })
}

/// A close can retire the launch before the native pane reaches its prompt.
/// Run before publishing the physical census, using only handles owned here.
fn reclaim_closed_idle_runtimes(
    prefs_path: &Path,
    prefs: &crate::SchedulerPrefs,
    entries: &[RegisteredMonitorRuntime],
) -> bool {
    use crate::cli::{action_obligation, execution_state};
    let is_idle = |runtime: &gwt_agent::SessionRuntimeState| {
        runtime.status == gwt_agent::AgentStatus::Idle && runtime.is_current_normal_stop()
    };
    let mut refresh_inventory = false;
    for entry in entries {
        let registration = &entry.registration;
        let number = registration.issue_number;
        if registration.review_dispatch
            || entry.handle.tree_exit_confirmed()
            || !is_confirmed_closed(prefs, number)
        {
            continue;
        }
        let close = || {
            let proof = runtime_proof(entry)?;
            if !is_idle(&proof.runtime) {
                return Ok(None);
            }
            let Some(identity) = gwt_agent::SessionExecutionIdentity::from_session(&proof.session)
                .map_err(io::Error::other)?
            else {
                return Ok(None);
            };
            let worktree = &registration.worktree_path;
            crate::session_finalizer::finalize_exact_close_if(
                &registration.sessions_dir,
                &identity,
                registration.incarnation,
                &entry.handle,
                &registration.window_id,
                gwt_agent::AgentStatus::Stopped,
                Some(false),
                None,
                true, // settled automatic close
                |runtime| {
                    // An accepted prompt invalidates the Stop receipt, even
                    // before its first hook publishes Running.
                    if !is_idle(runtime) {
                        return Ok(false);
                    }
                    let Some(record) = execution_state::load(worktree)? else {
                        return Ok(false);
                    };
                    if record.owner_number != number
                        || record.primary_session_id != registration.session_id
                        || record.status != ExecutionControlStatus::Completed
                        || !execution_state::integrity_ok(&record)
                        || !execution_state::execution_binding_authorizes_current_generation(
                            worktree,
                            ExecutionOwnerKey {
                                kind: record.owner_kind,
                                number,
                            },
                            &identity.session_id,
                            &identity.execution_binding.identity,
                        )?
                    {
                        return Ok(false);
                    }
                    let clear = action_obligation::load(worktree)?.is_none_or(|state| {
                        state.session_id == identity.session_id
                            && action_obligation::integrity_ok(&state)
                            && state.obligations.iter().all(|item| item.settled.is_some())
                    });
                    Ok(clear
                        && is_confirmed_closed(&crate::load_scheduler_prefs(prefs_path)?, number))
                },
            )
        };
        match close() {
            Ok(Some(())) => refresh_inventory = true,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(target: "gwt.monitor.runtime", issue_number = number, session_id = %registration.session_id, %error, "could not reclaim settled Monitor runtime");
            }
        }
    }
    refresh_inventory
}

#[cfg(test)]
fn reconcile_project(
    project_root: &Path,
    sessions_dir: &Path,
    entries: &[RegisteredMonitorRuntime],
    inventory: &crate::session_inventory::SessionInventory,
) -> io::Result<()> {
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        // test-hygiene: allow-wall-clock-deadline The bound the host puts on one Project pass; only a stuck pass reaches it.
        std::time::Instant::now() + Duration::from_secs(5),
    );
    let census = publish_project_census(project_root, sessions_dir, entries)?;
    settle_duplicate_runtimes(project_root, sessions_dir, entries, inventory, &census)
}

/// One project's stored census, with what it was decided from.
struct ProjectCensus {
    prefs: crate::SchedulerPrefs,
    /// Read again only when this pass ended a runtime.
    refreshed_inventory: Option<crate::session_inventory::SessionInventory>,
    counts: BTreeMap<u64, usize>,
}

fn publish_project_census(
    project_root: &Path,
    sessions_dir: &Path,
    entries: &[RegisteredMonitorRuntime],
) -> io::Result<ProjectCensus> {
    let prefs_path = crate::scheduler_prefs_path_for_repo_path(project_root);
    let prefs = crate::load_scheduler_prefs(&prefs_path)?;
    let stopped =
        apply_requested_runtime_stops(project_root, entries, &prefs.monitor_runtime_stop_requests)?;
    let reclaimed = reclaim_closed_idle_runtimes(&prefs_path, &prefs, entries);
    let refreshed_inventory = (stopped || reclaimed).then(|| {
        crate::session_inventory::ProjectSessionCensus::capture(sessions_dir).observe(project_root)
    });
    let counts = publish_counts(project_root, entries)?;
    Ok(ProjectCensus {
        prefs,
        refreshed_inventory,
        counts,
    })
}

fn settle_duplicate_runtimes(
    project_root: &Path,
    sessions_dir: &Path,
    entries: &[RegisteredMonitorRuntime],
    inventory: &crate::session_inventory::SessionInventory,
    census: &ProjectCensus,
) -> io::Result<()> {
    let ProjectCensus {
        prefs,
        refreshed_inventory,
        counts: complete_counts,
    } = census;
    let inventory = refreshed_inventory.as_ref().unwrap_or(inventory);
    // The PM asked for these seats next to the running one, so they are not
    // duplicates. Only the exact bound Session is exempt.
    let alongside = prefs
        .launch_reservations
        .iter()
        .filter(|reservation| reservation.alongside)
        .filter_map(|reservation| {
            Some((reservation.issue_number, reservation.session_id.as_deref()?))
        })
        .collect::<BTreeSet<_>>();
    let mut groups = BTreeMap::<u64, Vec<&RegisteredMonitorRuntime>>::new();
    let mut alongside_live = BTreeSet::<(u64, &str)>::new();
    for entry in entries
        .iter()
        .filter(|entry| !entry.registration.review_dispatch && !entry.handle.tree_exit_confirmed())
    {
        let seat = (
            entry.registration.issue_number,
            entry.registration.session_id.as_str(),
        );
        if alongside.contains(&seat) {
            alongside_live.insert(seat);
            continue;
        }
        groups
            .entry(entry.registration.issue_number)
            .or_default()
            .push(entry);
    }
    // Another host counts its own requested seats, which only the inventory shows here.
    alongside_live.extend(
        inventory
            .sessions
            .iter()
            .filter_map(|observed| Some((observed.issue_number?, observed.session_id.as_str())))
            .filter(|seat| alongside.contains(seat)),
    );
    for (issue_number, pair) in groups {
        // A review process is an independent dispatch, not a duplicate implementation.
        let mut live_sessions = inventory
            .sessions
            .iter()
            .filter(|observed| {
                observed.issue_number == Some(issue_number)
                    && !alongside.contains(&(issue_number, observed.session_id.as_str()))
                    && !entries.iter().any(|entry| {
                        entry.registration.review_dispatch
                            && entry.registration.session_id == observed.session_id
                    })
            })
            .collect::<Vec<_>>();
        // The runtimes were listed before the Sessions, so a reviewer that
        // started in between, or on another host, is only known by its record.
        if live_sessions.len() > 1 {
            live_sessions.retain(|observed| {
                let record = sessions_dir.join(format!("{}.toml", observed.session_id));
                !gwt_agent::Session::load(&record).is_ok_and(|session| session.review_dispatch)
            });
        }
        let live_implementations = live_sessions.len();
        let counted = complete_counts
            .get(&issue_number)
            .copied()
            .unwrap_or(0)
            .saturating_sub(
                alongside_live
                    .iter()
                    .filter(|(number, _)| *number == issue_number)
                    .count(),
            );
        if pair.len() < 2 && live_implementations < 2 && counted < 2 {
            continue;
        }
        let uncertain = inventory.uncertainties.iter().any(|uncertainty| {
            monitor_runtime_uncertainty_affects_issue(uncertainty, sessions_dir, issue_number)
        });
        if pair.len() != 2 || live_implementations != 2 || uncertain {
            // Issue #5132: name what was observed so the duplicate can be
            // picked without a separate pane.list.
            live_sessions.sort_by(|a, b| {
                (&a.started_at, &a.session_id).cmp(&(&b.started_at, &b.session_id))
            });
            let sessions = live_sessions
                .iter()
                .map(|observed| {
                    let window = pair
                        .iter()
                        .find(|entry| entry.registration.session_id == observed.session_id)
                        .map_or("not registered on this host", |entry| {
                            entry.registration.window_id.as_str()
                        });
                    format!(
                        "{} started {} window {window}",
                        observed.session_id, observed.started_at
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            park(
                project_root,
                issue_number,
                &format!(
                    "the complete exact pair could not be established (registered runtimes: {}, live implementation Sessions: {live_implementations}, uncertain evidence: {}; oldest first: {sessions})",
                    pair.len(),
                    if uncertain { "yes" } else { "no" },
                ),
            )?;
            continue;
        }
        let proofs = match pair
            .iter()
            .map(|entry| runtime_proof(entry))
            .collect::<io::Result<Vec<_>>>()
        {
            Ok(proofs) => proofs,
            Err(error) => {
                park(project_root, issue_number, &error.to_string())?;
                continue;
            }
        };
        let kind = if proofs.iter().any(|proof| {
            proof
                .session
                .execution_binding
                .as_ref()
                .is_some_and(|binding| binding.owner_kind == "spec")
        }) {
            ExecutionOwnerKind::Spec
        } else {
            ExecutionOwnerKind::Issue
        };
        let diagnosis = diagnose_owner(
            project_root,
            ExecutionOwnerKey {
                kind,
                number: issue_number,
            },
        );
        let holder = if diagnosis.ecr_status == Some(ExecutionControlStatus::Active)
            && diagnosis.holder_runtime.as_deref() == Some("live")
        {
            pair.iter().position(|entry| {
                Some(entry.registration.session_id.as_str())
                    == diagnosis.holder_session_id.as_deref()
            })
        } else {
            None
        };
        let Some(holder) = holder else {
            park(
                project_root,
                issue_number,
                "no unique live ECR holder could be identified",
            )?;
            continue;
        };
        let target = 1 - holder;
        let result = stop_monitor_duplicate(
            project_root,
            issue_number,
            sessions_dir,
            &proofs,
            &pair[target].registration.session_id,
            || {
                // Repair the projection while authority is leased, before kill can
                // emit a late WindowClosed/agent_failed for the discarded binding.
                let (_, rebound) = crate::try_mutate_scheduler_prefs(
                    &crate::scheduler_prefs_path_for_repo_path(project_root),
                    |prefs| {
                        let mut monitor = crate::SchedulerState::with_prefs(
                            crate::SchedulerConfig::default(),
                            prefs.clone(),
                        );
                        let rebound = monitor.bind_duplicate_runtime_holder(
                            issue_number,
                            &pair[target].registration.window_id,
                            &pair[holder].registration.window_id,
                        );
                        if rebound {
                            *prefs = monitor.prefs();
                        }
                        Ok(rebound)
                    },
                )?;
                if !rebound {
                    return Err(io::Error::other(
                        "Monitor binding changed before exact stop",
                    ));
                }
                crate::session_finalizer::kill_and_reap(
                    &pair[target].handle,
                    &pair[target].registration.window_id,
                )
            },
        );
        match result {
            Ok(MonitorDuplicateStopOutcome::Stopped) => {
                tracing::info!(target: "gwt.monitor.runtime", issue_number, session_id = %pair[target].registration.session_id, holder_session_id = %pair[holder].registration.session_id, "revoked exact nonholder Monitor runtime")
            }
            Ok(MonitorDuplicateStopOutcome::Refused { reason }) => {
                park(project_root, issue_number, &reason)?
            }
            Err(error) => park(project_root, issue_number, &error.to_string())?,
        }
    }
    publish_counts(project_root, entries).map(|_| ())
}

#[cfg(test)]
mod prefs_io_tests {
    use super::*;

    #[test]
    fn projects_without_monitor_runtimes_skip_census_and_release_dead_host_slots() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let path = crate::scheduler_prefs_path_for_repo_path(project.path());
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.record_monitor_runtime_counts(
            u32::MAX,
            1,
            BTreeMap::from([(6743, 1)]),
            "2026-01-01T00:00:00Z",
        );
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        let projects = BTreeMap::from([(
            project.path().to_path_buf(),
            gwt_core::paths::gwt_sessions_dir(),
        )]);
        let before = crate::session_inventory::ProjectSessionCensus::captures_for_test();
        for _ in 0..2 {
            reconcile_projects(&projects, &[]).unwrap();
        }
        assert!(crate::load_scheduler_prefs(&path)
            .unwrap()
            .monitor_runtime_counts
            .values()
            .all(|host| host.counts.is_empty() && host.windows.is_empty()));
        assert_eq!(
            crate::session_inventory::ProjectSessionCensus::captures_for_test() - before,
            0,
            "an idle project must release dead-host slots without a machine-wide Session census"
        );
    }

    /// The census of a host that ended before the clock was set back carries a
    /// future stamp. Its slot must still come free.
    #[test]
    fn a_dead_host_is_released_after_the_clock_was_set_back() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let path = crate::scheduler_prefs_path_for_repo_path(project.path());
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        let own_started = crate::process::host_process_start_time(std::process::id()).unwrap();
        for (pid, started, issue) in [(u32::MAX, 1, 6743), (std::process::id(), own_started, 7)] {
            monitor.record_monitor_runtime_counts(
                pid,
                started,
                BTreeMap::from([(issue, 1)]),
                "2099-01-01T00:00:00Z",
            );
        }
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();

        assert!(publish_counts(project.path(), &[]).unwrap().is_empty());
        assert!(crate::load_scheduler_prefs(&path)
            .unwrap()
            .monitor_runtime_counts
            .values()
            .all(|host| host.counts.is_empty()));
    }

    /// The caller releases a slot on this answer, so a census that was not
    /// stored must not read as success.
    #[test]
    fn a_census_that_was_not_stored_is_reported() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let worker = |runtimes: Option<Vec<RegisteredMonitorRuntime>>| {
            spawn(
                project.path().to_path_buf(),
                gwt_core::paths::gwt_sessions_dir(),
                move || runtimes.clone(),
            )
            .unwrap()
        };
        assert!(worker(None)
            .scan_trigger()
            .publish_current_census()
            .is_err());
        worker(Some(Vec::new()))
            .scan_trigger()
            .publish_current_census()
            .unwrap();

        let path = crate::scheduler_prefs_path_for_repo_path(project.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for path in [path.clone(), path.with_extension("committed.json")] {
            std::fs::write(path, "not json").unwrap();
        }
        assert!(worker(Some(Vec::new()))
            .scan_trigger()
            .publish_current_census()
            .is_err());
    }

    #[test]
    fn unchanged_census_of_a_registered_project_opens_no_registry_transaction() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project = gwt_core::paths::gwt_home().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&project);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut seed = serde_json::to_value(crate::SchedulerPrefs::default()).unwrap();
        seed["agent_roster"] = serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811", "agent_id":"codex",
            "name":"Cedar", "enabled":true, "created_at":"2026-10-01T00:00:00Z"
        }]});
        let seed = serde_json::to_string_pretty(&seed).unwrap();
        std::fs::write(&path, &seed).unwrap();
        std::fs::write(path.with_extension("committed.json"), &seed).unwrap();
        crate::agent_registry::ensure_active_for_project(&project).unwrap();
        let decodes = || {
            let io = crate::agent_registry::take_registry_io_for_test();
            (io.mirror_decodes, io.validated_payloads.len())
        };

        // The first census records this host; the next one warms the read.
        publish_counts(&project, &[]).unwrap();
        publish_counts(&project, &[]).unwrap();
        decodes();
        assert!(publish_counts(&project, &[]).unwrap().is_empty());
        assert_eq!(decodes(), (0, 0), "an unchanged census decodes nothing");

        // A census that has something to record still commits it.
        let mut prefs = crate::load_scheduler_prefs(&path).unwrap();
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        monitor.record_monitor_runtime_counts(
            u32::MAX,
            1,
            BTreeMap::from([(43, 1)]),
            "2000-01-01T00:00:01Z",
        );
        prefs.monitor_runtime_counts = monitor.prefs().monitor_runtime_counts;
        crate::try_mutate_scheduler_prefs(&path, |committed| {
            committed.monitor_runtime_counts = prefs.monitor_runtime_counts.clone();
            Ok(())
        })
        .unwrap();
        decodes();
        assert!(publish_counts(&project, &[]).unwrap().is_empty());
        assert_ne!(
            decodes(),
            (0, 0),
            "a dead host is released in a transaction"
        );
        assert!(crate::load_scheduler_prefs(&path)
            .unwrap()
            .monitor_runtime_counts
            .values()
            .all(|host| host.counts.is_empty() && host.windows.is_empty()));

        // A write that still awaits its durability confirmation is confirmed
        // by the census transaction, not skipped past.
        publish_counts(&project, &[]).unwrap();
        std::fs::write(
            crate::agent_registry::path().with_extension("unconfirmed"),
            b"",
        )
        .unwrap();
        decodes();
        publish_counts(&project, &[]).unwrap();
        assert_ne!(decodes(), (0, 0));
    }

    #[test]
    fn prefs_cache_five_second_io_counts() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const CHILD: &str = "GWT_TEST_MONITOR_PREFS_IO_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // Other tests may legitimately evict entries from the bounded
            // process-wide cache. Measure this cadence in its own process.
            let output = gwt_core::process::hidden_command(
                std::env::current_exe().expect("test binary"),
            )
            .args([
                "--exact",
                "monitor_duplicate_runtime::prefs_io_tests::prefs_cache_five_second_io_counts",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("preferences I/O fixture");
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let path = crate::scheduler_prefs_path_for_repo_path(project.path());
        let pid = std::process::id();
        let started = crate::process::host_process_start_time(pid).unwrap();
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.record_monitor_runtime_counts(
            pid,
            started,
            BTreeMap::new(),
            "2000-01-01T00:00:00Z",
        );
        let mut fixture = serde_json::to_string_pretty(&monitor.prefs()).unwrap();
        fixture.extend(std::iter::repeat_n(' ', 524 * 1024 - fixture.len()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &fixture).unwrap();
        let before = crate::scheduler::prefs_io_counts_for_test();
        // One five-second cadence: two census publications, capacity, claim renewal,
        // live-window lookup, and eight window observations on a convergence tick.
        for _ in 0..2 {
            publish_counts(project.path(), &[]).unwrap();
        }
        for _ in 0..11 {
            crate::load_scheduler_prefs(&path).unwrap();
        }
        let after = crate::scheduler::prefs_io_counts_for_test();
        let measured = (after.0 - before.0, after.1 - before.1);
        println!("Issue #5499: 536576-byte fixture, modeled 5s, 2 publications + 11 reads: parses={}, canonical writes={} (each write also saves a committed sidecar)", measured.0, measured.1);
        assert_eq!(measured, (1, 0));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), fixture);

        let before = crate::scheduler::prefs_io_counts_for_test();
        for _ in 0..2 {
            publish_counts(project.path(), &[]).unwrap();
        }
        for _ in 0..11 {
            crate::load_scheduler_prefs(&path).unwrap();
        }
        assert_eq!(
            crate::scheduler::prefs_io_counts_for_test(),
            before,
            "warm cadence performs no parses or writes"
        );

        // Membership changes still commit, including one durable dead-host tombstone.
        monitor.record_monitor_runtime_windows(
            pid,
            started,
            BTreeMap::from([(42, 1)]),
            BTreeMap::from([("pane".into(), 42)]),
            "2000-01-01T00:00:01Z",
        );
        monitor.record_monitor_runtime_counts(
            u32::MAX,
            1,
            BTreeMap::from([(43, 1)]),
            "2000-01-01T00:00:01Z",
        );
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        let before = crate::scheduler::prefs_io_counts_for_test().1;
        assert!(publish_counts(project.path(), &[]).unwrap().is_empty());
        assert_eq!(crate::scheduler::prefs_io_counts_for_test().1 - before, 1);
        let prefs = crate::load_scheduler_prefs(&path).unwrap();
        assert!(prefs
            .monitor_runtime_counts
            .values()
            .all(|host| host.counts.is_empty() && host.windows.is_empty()));
        let committed = std::fs::read(&path).unwrap();
        publish_counts(project.path(), &[]).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            committed,
            "dead-host tombstones are not heartbeats"
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    fn reconcile_project(
        project: &Path,
        sessions: &Path,
        entries: &[RegisteredMonitorRuntime],
    ) -> io::Result<()> {
        let inventory =
            crate::session_inventory::ProjectSessionCensus::capture(sessions).observe(project);
        super::reconcile_project(project, sessions, entries, &inventory)
    }

    struct PtyGuard(Arc<PtyHandle>);
    impl Drop for PtyGuard {
        fn drop(&mut self) {
            let _ = crate::session_finalizer::kill_and_reap(&self.0, "test-cleanup");
        }
    }

    fn runtime(
        project: &Path,
        sessions: &Path,
        session: &gwt_agent::Session,
        incarnation: u64,
    ) -> (RegisteredMonitorRuntime, PtyGuard) {
        let id = &session.id;
        let handle = Arc::new(
            PtyHandle::spawn(gwt_terminal::pty::SpawnConfig {
                command: "sleep".into(),
                args: vec!["60".into()],
                cols: 80,
                rows: 24,
                env: Default::default(),
                remove_env: vec![],
                cwd: Some(project.into()),
            })
            .unwrap(),
        );
        let mut sidecar = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        sidecar.execution_identity =
            gwt_agent::SessionExecutionIdentity::from_session(session).unwrap();
        sidecar.runtime_incarnation = Some(incarnation);
        sidecar.host_started_at = crate::process::host_process_start_time(std::process::id());
        sidecar.child_pid = handle.process_id();
        sidecar.child_started_at = sidecar
            .child_pid
            .and_then(crate::process::host_process_start_time);
        sidecar
            .save(&gwt_agent::runtime_state_path_for_pid(
                sessions,
                std::process::id(),
                id,
            ))
            .unwrap();
        let entry = RegisteredMonitorRuntime {
            registration: MonitorRuntimeRegistration {
                window_id: format!("tab::{id}"),
                session_id: id.clone(),
                issue_number: 4466,
                worktree_path: project.into(),
                project_root: project.into(),
                sessions_dir: sessions.into(),
                incarnation,
                review_dispatch: false,
            },
            handle: handle.clone(),
        };
        (entry, PtyGuard(handle))
    }

    #[test]
    fn two_unbound_live_ptys_are_counted_and_parked_without_gui_dispatch() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pair = ["first", "second"].map(|id| {
            let mut session = gwt_agent::Session::new(
                project.path(),
                "work/issue-4466",
                gwt_agent::AgentId::Codex,
            );
            session.id = id.into();
            session.linked_issue_number = Some(4466);
            session.launch_route = gwt_agent::LaunchRoute::Autonomous;
            session.project_state_root = Some(project.path().into());
            session.save(&sessions).unwrap();
            session
        });
        let (first, _first_guard) = runtime(project.path(), &sessions, &pair[0], 1);
        let (second, _second_guard) = runtime(project.path(), &sessions, &pair[1], 2);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
        crate::save_scheduler_prefs(&prefs_path, &crate::SchedulerPrefs::default()).unwrap();
        // No GUI event loop or pane.list exists in this fixture.
        reconcile_project(project.path(), &sessions, &[first.clone(), second.clone()]).unwrap();
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project.path()))
                .unwrap();
        let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        assert_eq!(monitor.active_count(), 2, "both real PTYs consume slots");
        assert!(
            monitor.agent_status().needs_human.contains(&4466),
            "neither holds ECR authority"
        );
        assert!(first.handle.try_wait().unwrap().is_none());
        assert!(second.handle.try_wait().unwrap().is_none());
    }

    #[test]
    fn uncaptured_live_peer_is_parked_without_stopping_the_local_runtime() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pair =
            crate::cli::execution_state::seed_monitor_pair_for_test(project.path(), &sessions);
        let (local, _local_guard) = runtime(project.path(), &sessions, &pair[0], 1);
        let (peer, _peer_guard) = runtime(project.path(), &sessions, &pair[1], 2);
        // The worker has a captured handle for only one member, as with two hosts.
        reconcile_project(project.path(), &sessions, std::slice::from_ref(&local)).unwrap();
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project.path()))
                .unwrap();
        let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        assert!(monitor.agent_status().needs_human.contains(&4466));
        assert!(local.handle.try_wait().unwrap().is_none());
        assert!(peer.handle.try_wait().unwrap().is_none());
    }

    /// The PM asked for the second seat, so neither seat is a duplicate, and
    /// both still take a slot.
    #[test]
    fn a_seat_the_pm_asked_for_alongside_is_neither_parked_nor_stopped() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pair =
            crate::cli::execution_state::seed_monitor_pair_for_test(project.path(), &sessions);
        let (first, _first_guard) = runtime(project.path(), &sessions, &pair[0], 1);
        let (requested, _requested_guard) = runtime(project.path(), &sessions, &pair[1], 2);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
        crate::save_scheduler_prefs(
            &prefs_path,
            &crate::SchedulerPrefs {
                launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                    issue_number: 4466,
                    window_id: first.registration.window_id.clone(),
                }],
                launch_reservations: vec![crate::scheduler::LaunchReservation {
                    reservation_id: "requested-by-pm".into(),
                    issue_number: 4466,
                    agent_member_id: None,
                    alongside: true,
                    requested_at: "2026-01-01T00:00:00Z".into(),
                    claim: None,
                    session_id: Some(pair[1].id.clone()),
                    opened_member_id: None,
                    failure: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        // The second scan has a handle for the first seat only, as when
        // another host runs the requested one.
        for entries in [vec![first.clone(), requested.clone()], vec![first.clone()]] {
            reconcile_project(project.path(), &sessions, &entries).unwrap();
            let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
            assert!(prefs
                .launched_issues
                .iter()
                .any(|launched| launched.issue_number == 4466
                    && launched.window_id == first.registration.window_id));
            assert_eq!(
                prefs
                    .monitor_runtime_counts
                    .values()
                    .filter_map(|host| host.counts.get(&4466))
                    .sum::<usize>(),
                entries.len(),
                "a requested seat still occupies its slot"
            );
            let monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
            assert!(!monitor.agent_status().needs_human.contains(&4466));
            assert!(first.handle.try_wait().unwrap().is_none());
            assert!(requested.handle.try_wait().unwrap().is_none());
        }
    }

    #[test]
    fn a_reviewer_whose_window_is_not_listed_yet_is_no_duplicate() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pair =
            crate::cli::execution_state::seed_monitor_pair_for_test(project.path(), &sessions);
        let mut review = pair[1].clone();
        review.id = "reviewer".into();
        review.review_dispatch = true;
        review.save(&sessions).unwrap();
        let (worker, _worker_guard) = runtime(project.path(), &sessions, &pair[0], 1);
        let (_reviewer, _reviewer_guard) = runtime(project.path(), &sessions, &review, 2);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
        let parked = || {
            reconcile_project(project.path(), &sessions, std::slice::from_ref(&worker)).unwrap();
            let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
            prefs
                .failed_issues
                .into_iter()
                .map(|row| row.message)
                .next()
        };
        assert_eq!(parked(), None, "one agent works, and one reviews");

        // Two agents at work still park the task, with a reviewer beside them.
        let (_second, _second_guard) = runtime(project.path(), &sessions, &pair[1], 3);
        let message = parked().expect("a second implementation");
        assert!(
            message.contains("live implementation Sessions: 2"),
            "{message}"
        );
        assert!(!message.contains("reviewer"), "{message}");

        // What gwt did not record as a review is an implementation.
        review.review_dispatch = false;
        review.save(&sessions).unwrap();
        let message = parked().expect("a third implementation");
        assert!(
            message.contains("live implementation Sessions: 3"),
            "{message}"
        );
    }

    #[test]
    fn issue_5132_unestablished_pair_reason_names_the_sessions_and_the_monitor_binding() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pair =
            crate::cli::execution_state::seed_monitor_pair_for_test(project.path(), &sessions);
        let (local, _local_guard) = runtime(project.path(), &sessions, &pair[0], 1);
        let (_peer, _peer_guard) = runtime(project.path(), &sessions, &pair[1], 2);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
        crate::save_scheduler_prefs(
            &prefs_path,
            &crate::SchedulerPrefs {
                launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                    issue_number: 4466,
                    window_id: local.registration.window_id.clone(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let reason = || {
            reconcile_project(project.path(), &sessions, std::slice::from_ref(&local)).unwrap();
            crate::load_scheduler_prefs(&prefs_path)
                .unwrap()
                .failed_issues
                .into_iter()
                .find(|failed| failed.issue_number == 4466)
                .expect("parked with a reason")
                .message
        };
        let first = reason();
        for expected in [
            "duplicate Monitor runtimes: the complete exact pair could not be established",
            "registered runtimes: 1",
            "live implementation Sessions: 2",
            "holder started ",
            "window tab::holder",
            "nonholder started ",
            "window not registered on this host",
            "no automatic stop (Issue #4466 AC-5)",
            "Monitor binding before park: tab::holder",
        ] {
            assert!(first.contains(expected), "missing {expected:?} in {first}");
        }
        // Parking clears the binding; the next scan must not erase that evidence.
        assert_eq!(reason(), first);
    }

    #[test]
    fn registered_project_without_ptys_releases_a_dead_hosts_slots() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut old_host = gwt_core::process::hidden_command("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = old_host.id();
        let started = crate::process::host_process_start_time(pid).unwrap();
        old_host.kill().unwrap();
        old_host.wait().unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.record_monitor_runtime_counts(
            pid,
            started,
            BTreeMap::from([(4466, 2)]),
            "2026-01-01T00:00:00Z",
        );
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let projects = BTreeMap::from([(project.path().to_path_buf(), sessions)]);
        reconcile_projects(&projects, &[]).unwrap();
        let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        assert_eq!(
            monitor.active_count(),
            0,
            "no new PTY is needed to release dead-host occupancy"
        );
    }

    #[test]
    fn nonholder_pty_exits_and_holder_survives_without_gui_dispatch() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pair =
            crate::cli::execution_state::seed_monitor_pair_for_test(project.path(), &sessions);
        let (holder, _holder_guard) = runtime(project.path(), &sessions, &pair[0], 1);
        let (duplicate, _duplicate_guard) = runtime(project.path(), &sessions, &pair[1], 2);
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        // A late duplicate ACK took the projection; it did not take ECR authority.
        monitor.complete_active_launch(4466, &holder.registration.window_id);
        monitor.complete_active_launch(4466, &duplicate.registration.window_id);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let holder_before = std::fs::read(sessions.join("holder.toml")).unwrap();
        reconcile_project(
            project.path(),
            &sessions,
            &[duplicate.clone(), holder.clone()],
        )
        .unwrap();
        assert!(
            duplicate.handle.try_wait().unwrap().is_some(),
            "the captured nonholder PTY must exit"
        );
        assert!(
            holder.handle.try_wait().unwrap().is_none(),
            "current ECR holder must remain live"
        );
        assert_eq!(
            std::fs::read(sessions.join("holder.toml")).unwrap(),
            holder_before
        );
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::load_scheduler_prefs(&prefs_path).unwrap(),
        );
        assert_eq!(monitor.active_count(), 1);
        assert_eq!(
            monitor.launched_window_id(4466).as_deref(),
            Some(holder.registration.window_id.as_str())
        );
        monitor.record_agent_window_failed(&duplicate.registration.window_id, "late PTY exit");
        assert_eq!(
            monitor.active_count(),
            1,
            "late exit cannot release the holder"
        );
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;
    use crate::cli::execution_state::{self, ExecutionOwnerKey, ExecutionOwnerKind};
    use gwt_agent::{AgentStatus, Session, SessionExecutionBinding, SessionExecutionIdentity};
    use gwt_core::test_support::ScopedEnvOverride;

    struct StopFixture {
        project: tempfile::TempDir,
        sessions: PathBuf,
        owner: ExecutionOwnerKey,
        session: Session,
        runtime: gwt_agent::SessionRuntimeState,
        entry: RegisteredMonitorRuntime,
        child_pid: u32,
        root_exit_file: PathBuf,
    }

    fn is_process_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            crate::process::host_process_liveness(pid)
                .expect("native child liveness must be observable")
        }
        #[cfg(unix)]
        {
            let mut system = sysinfo::System::new().expect("initialize test process observation");
            let pid = sysinfo::Pid::from_u32(pid);
            system.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::Some(&[pid]),
                true,
                sysinfo::ProcessRefreshKind::nothing(),
            );
            system
                .process(pid)
                .is_some_and(|process| process.status() != sysinfo::ProcessStatus::Zombie)
        }
    }

    fn with_stop_fixture(test: impl FnOnce(&mut StopFixture)) {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session_env = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let project = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(project.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number: 4168,
        };
        execution_state::materialize_at_launch(
            project.path(),
            owner.kind,
            owner.number,
            "holder",
            "gwt-execute",
            false,
        )
        .unwrap();
        execution_state::ensure_generation_ledger(
            project.path(),
            owner,
            execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding = execution_state::current_execution_binding(project.path(), owner)
            .unwrap()
            .unwrap();
        let mut session = Session::new(project.path(), "main", gwt_agent::AgentId::Codex);
        session.id = "holder".into();
        session.project_state_root = Some(project.path().into());
        session.linked_issue_number = Some(4168);
        session.execution_binding = Some(SessionExecutionBinding {
            schema_version: SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "issue".into(),
            owner_number: 4168,
            identity: binding,
            capability_generation: 1,
        });
        session.status = AgentStatus::Running;
        session.restore_window_on_startup = true;
        session.save(&sessions).unwrap();
        let child_file = project.path().join("child.pid");
        let root_exit_file = project.path().join("exit-root");
        let (command, args) = if cfg!(windows) {
            ("powershell", vec!["-NoProfile", "-NonInteractive", "-Command", "$child = Start-Process ping -ArgumentList '-n','61','127.0.0.1' -WindowStyle Hidden -PassThru; Set-Content -LiteralPath $env:GWT_TEST_CHILD_PID -Value $child.Id; while (-not (Test-Path -LiteralPath $env:GWT_TEST_ROOT_EXIT)) { Start-Sleep -Milliseconds 100 }"])
        } else {
            (
                "/bin/sh",
                vec![
                    "-c",
                    "trap '' HUP; sleep 60 & printf '%s' \"$!\" > \"$GWT_TEST_CHILD_PID\"; while [ ! -f \"$GWT_TEST_ROOT_EXIT\" ]; do sleep 0.1; done",
                ],
            )
        };
        let handle = Arc::new(
            PtyHandle::spawn(gwt_terminal::pty::SpawnConfig {
                command: command.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                cols: 80,
                rows: 24,
                env: std::collections::HashMap::from([
                    (
                        "GWT_TEST_CHILD_PID".into(),
                        child_file.display().to_string(),
                    ),
                    (
                        "GWT_TEST_ROOT_EXIT".into(),
                        root_exit_file.display().to_string(),
                    ),
                ]),
                remove_env: vec![],
                cwd: Some(project.path().into()),
            })
            .unwrap(),
        );
        #[cfg(windows)]
        handle.write_input(b"\x1b[1;1R").unwrap();
        struct Cleanup(Arc<PtyHandle>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = crate::session_finalizer::kill_and_reap(&self.0, "test-cleanup");
            }
        }
        let _cleanup = Cleanup(handle.clone());
        // test-hygiene: allow-wall-clock-deadline Bound the external OS child's PID publication; no virtual-clock equivalent exists.
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let child_pid = loop {
            if let Some(pid) = std::fs::read_to_string(&child_file)
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(
                // test-hygiene: allow-wall-clock-deadline Observe actual child startup rather than asserting scheduler timing.
                std::time::Instant::now() < deadline,
                "child PID not published"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        let mut runtime = gwt_agent::SessionRuntimeState::new(AgentStatus::Running);
        runtime.execution_identity = SessionExecutionIdentity::from_session(&session).unwrap();
        runtime.runtime_incarnation = Some(7);
        runtime.host_started_at = crate::process::host_process_start_time(std::process::id());
        runtime.child_pid = handle.process_id();
        runtime.child_started_at = runtime
            .child_pid
            .and_then(crate::process::host_process_start_time);
        runtime
            .save(&gwt_agent::runtime_state_path(&sessions, &session.id))
            .unwrap();
        let entry = RegisteredMonitorRuntime {
            registration: MonitorRuntimeRegistration {
                window_id: "closed-tab::holder".into(),
                session_id: session.id.clone(),
                issue_number: 4168,
                worktree_path: project.path().into(),
                project_root: project.path().into(),
                sessions_dir: sessions.clone(),
                incarnation: 7,
                review_dispatch: false,
            },
            handle,
        };
        test(&mut StopFixture {
            project,
            sessions,
            owner,
            session,
            runtime,
            entry,
            child_pid,
            root_exit_file,
        });
    }

    #[test]
    fn closed_idle_completed_runtime_releases_its_slot_on_reconciliation() {
        use crate::cli::action_obligation;
        use gwt_github::{Cache, IssueNumber, IssueSnapshot, IssueState, UpdatedAt};

        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                sessions,
                owner,
                session,
                runtime,
                entry,
                ..
            } = fixture;
            let root = project.path();
            let prefs_path = crate::scheduler_prefs_path_for_repo_path(root);
            let cache =
                Cache::new(crate::issue_cache::issue_cache_root_for_repo_path_or_detached(root));
            let revision = "2026-11-17T21:35:00Z";
            cache
                .write_snapshot(&IssueSnapshot {
                    author_login: None,
                    number: IssueNumber(owner.number),
                    title: "Owner with a stale open cache row".into(),
                    body: String::new(),
                    labels: vec![gwt_github::issue_auto_claim::QUEUED_LABEL.into()],
                    state: IssueState::Open,
                    updated_at: UpdatedAt::new(revision),
                    comments: Vec::new(),
                })
                .unwrap();
            session.status = AgentStatus::Idle;
            session.launch_route = gwt_agent::LaunchRoute::Autonomous;
            session.save(sessions).unwrap();
            runtime.status = AgentStatus::Idle;
            let mut stop =
                gwt_agent::session::CurrentHookEventObservation::pending("Stop").unwrap();
            stop.outcome = Some(gwt_agent::session::HookCompletionOutcome::Normal);
            runtime.current_hook_event = Some(stop.clone());
            let runtime_path = gwt_agent::runtime_state_path(sessions, &session.id);
            let publish_runtime = |runtime: &gwt_agent::SessionRuntimeState| {
                std::fs::write(&runtime_path, serde_json::to_vec(runtime).unwrap()).unwrap();
            };
            publish_runtime(runtime);
            let tick = || {
                let inventory = crate::session_inventory::observe_sessions(root, sessions);
                reconcile_project(root, sessions, std::slice::from_ref(entry), &inventory).unwrap();
            };
            let status = || {
                let mut env = crate::cli::TestEnv::new(root.into());
                let (code, output) = crate::cli::run_collect(
                    &mut env,
                    crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorStatus {
                        project_root: Some(root.into()),
                    }),
                )
                .unwrap();
                assert_eq!(code, 0, "{output}");
                serde_json::from_str::<serde_json::Value>(&output).unwrap()
            };
            tick();
            assert_eq!(status()["occupied_slot_count"], 1);

            assert!(matches!(
                execution_state::settle(
                    root,
                    &session.id,
                    execution_state::ExecutionSettlement::Completed,
                )
                .unwrap(),
                execution_state::SettleResult::Settled(_)
            ));
            tick();
            assert_eq!(
                status()["occupied_slot_count"],
                1,
                "open owner keeps its pane"
            );

            action_obligation::mark_from_prompt(root, &session.id, "Create a pull request")
                .unwrap();
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::load_scheduler_prefs(&prefs_path).unwrap(),
            );
            monitor.record_closed(owner.number, Some(revision.into()));
            crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
            tick();
            assert_eq!(status()["occupied_slot_count"], 1, "unsettled obligation");
            let mismatch = status()["session_row_mismatch"]["working_without_active_row"]
                .as_array()
                .unwrap()
                .clone();
            assert_eq!(mismatch[0]["issue_number"], owner.number);

            action_obligation::settle_kinds_best_effort(
                root,
                &session.id,
                &[action_obligation::ObligationKind::Pr],
                "test: delivery complete",
            );
            // Prompt admission invalidates Stop before the hook switches
            // the projected status to Running.
            runtime.current_hook_event = None;
            publish_runtime(runtime);
            tick();
            assert_eq!(
                status()["occupied_slot_count"],
                1,
                "idle status without Stop"
            );

            runtime.current_hook_event = Some(stop);
            publish_runtime(runtime);
            let registered = entry.clone();
            let worker = spawn(root.to_path_buf(), sessions.clone(), move || {
                Some(vec![registered.clone()])
            })
            .unwrap();
            let before = crate::load_scheduler_prefs(&prefs_path).unwrap();
            assert!(worker
                .scan_trigger()
                .reconcile_closed_slots(&before)
                .unwrap());
            let after = status();
            assert_eq!(after["occupied_slot_count"], 0, "{after}");
            assert!(entry.handle.stopped_by_finalizer());
            assert_eq!(
                after["session_row_mismatch"]["working_without_active_row"],
                serde_json::json!([]),
            );
        });
    }

    /// Issue #9165: a stopping Project asks the live seat, by its exact
    /// runtime and once, and ends nothing by asking.
    #[test]
    fn a_stopping_project_asks_the_live_seat_to_save_and_leaves_it_running() {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                sessions,
                entry,
                runtime,
                ..
            } = fixture;
            let root = project.path().to_path_buf();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            let host = crate::process::current_hostname();
            crate::agent_names::read_project_roster(&root, sessions).unwrap();
            let assignment: crate::agent_names::AgentMemberAssignment =
                serde_json::from_value(serde_json::json!({
                    "reservation_id": "reservation", "session_id": "holder",
                    "project_key": gwt_core::paths::project_scope_hash(&root).to_string(),
                    "issue_number": 4168, "spec_number": null,
                    "delivery_id": "delivery", "host_id": host,
                    "host_pid": std::process::id(),
                    "host_started_at": runtime.host_started_at,
                }))
                .unwrap();
            let window = "closed-tab::holder";
            crate::try_mutate_scheduler_prefs(&path, |prefs| {
                prefs.agent_roster.as_mut().unwrap().members[0].assignment = Some(assignment);
                prefs.enabled = false;
                prefs.stop_deadline_ms = Some(1);
                prefs
                    .launched_issues
                    .push(crate::scheduler::SchedulerLaunchedIssue {
                        issue_number: 4168,
                        window_id: window.into(),
                    });
                prefs.launch_bindings.insert(window.into(), 4168);
                prefs.launched_claims.insert(4168, "claim".into());
                prefs.launch_confirmations.insert(
                    4168,
                    crate::scheduler::SchedulerLaunchConfirmation {
                        window_id: window.into(),
                        claim_id: Some("claim".into()),
                        delivery_id: Some("delivery".into()),
                        confirmed_at: "2026-12-25T00:00:00Z".into(),
                    },
                );
                Ok(())
            })
            .unwrap();
            let prefs = || crate::load_scheduler_prefs(&path).unwrap();
            assert_eq!(prefs().seats_to_ask_before_stop(&host, None), [4168]);

            let ask = || {
                crate::scheduler::request_save_before_stop(
                    &root,
                    sessions,
                    4168,
                    crate::scheduler::AgentSwitchStop {
                        reason: "The Project is stopping".into(),
                        project_deadline_ms: Some(1),
                        by: None,
                        next: crate::scheduler::TaskStopNext::Hold,
                    },
                )
                .unwrap()
            };
            let operation = ask();
            assert_eq!(ask(), operation, "one stop, one request");
            let mut env = crate::cli::TestEnv::new(root.clone());
            let (code, output) = crate::cli::run_collect(
                &mut env,
                crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorStopAfterSave {
                    project_root: Some(root.clone()),
                    number: 4168,
                    reason: "wrong plan".into(),
                }),
            )
            .unwrap();
            assert_eq!(code, 0, "{output}");
            let answer: serde_json::Value = serde_json::from_str(&output).unwrap();
            assert_eq!(answer["status"], "save_requested");
            assert_eq!(answer["operation_id"], operation, "asked already");

            let asked = prefs();
            assert!(asked.seats_to_ask_before_stop(&host, None).is_empty());
            assert_eq!(asked.agent_switch_intents.len(), 1);
            let proof = asked.agent_switch_intents[&operation]
                .runtime_stop
                .as_ref()
                .unwrap();
            assert_eq!(proof.session_id, "holder");
            assert_eq!(Some(proof.runtime_incarnation), runtime.runtime_incarnation);
            assert!(asked.monitor_runtime_stop_requests.is_empty());
            assert_eq!(asked.launched_issues.len(), 1, "the slot is kept");
            assert!(
                !super::stop_requested_runtimes(&root, std::slice::from_ref(entry)).unwrap(),
                "asking ends nothing"
            );
            assert!(entry.handle.try_wait().unwrap().is_none());
        });
    }

    /// issue-monitor-autonomous-mode FR-091: the Issue leaves its slot, its
    /// process ends, and the queue goes on with it later.
    #[test]
    fn a_launch_stopped_for_memory_returns_to_the_queue() {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                entry,
                child_pid,
                ..
            } = fixture;
            let root = project.path().to_path_buf();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            let window = "closed-tab::holder";
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    enabled: true,
                    launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                        issue_number: 4168,
                        window_id: window.into(),
                    }],
                    launch_confirmations: std::collections::BTreeMap::from([(
                        4168,
                        crate::scheduler::SchedulerLaunchConfirmation {
                            window_id: window.into(),
                            claim_id: None,
                            delivery_id: None,
                            confirmed_at: "2026-12-24T00:00:00Z".into(),
                        },
                    )]),
                    ..Default::default()
                },
            );
            monitor.terminal_queue_push(&[4168], "pm", "2026-12-24T00:00:00Z");
            crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();

            let launches =
                crate::machine_memory_guard::newest_launches(std::slice::from_ref(&root));
            assert_eq!(launches.len(), 1);
            let (_, target) = &launches[0];
            assert!(crate::cli::issue::suspend_launch_for_memory(&root, target).unwrap());
            assert!(
                !crate::cli::issue::suspend_launch_for_memory(&root, target).unwrap(),
                "it no longer runs for the queue"
            );

            let prefs = crate::load_scheduler_prefs(&path).unwrap();
            assert_eq!(prefs.monitor_runtime_stop_requests.len(), 1);
            let record = &prefs.autonomous_records[0];
            assert_eq!(record.attempts, 0, "the work did not fail");
            assert_eq!(
                record.retry_hold_reason.as_deref(),
                Some(crate::scheduler::MEMORY_SUSPEND_REASON)
            );
            let monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
            assert!(monitor.running_launches().is_empty());
            assert_eq!(monitor.local_terminal_queue_numbers(), vec![4168]);

            // The owning host ends exactly the runtime that was captured.
            assert!(
                super::stop_requested_runtimes(&root, std::slice::from_ref(entry)).unwrap(),
                "the host acts on the request"
            );
            assert!(entry.handle.try_wait().unwrap().is_some());
            // test-hygiene: allow-wall-clock-deadline Bound the real OS descendant exit after the host's captured-tree cleanup.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            // test-hygiene: allow-wall-clock-deadline Observe process exit directly; elapsed time only caps a failed fixture.
            while is_process_alive(*child_pid) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(!is_process_alive(*child_pid));
        });
    }

    /// pm-agent FR-030, Issue #9844: a failover ends the exact process it
    /// replaces. When it can't tell which one that is, it says what is left to do.
    #[test]
    fn a_failover_ends_the_runtime_it_replaces() {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                sessions,
                session,
                runtime,
                entry,
                ..
            } = fixture;
            let root = project.path().to_path_buf();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            let saved = crate::SchedulerPrefs {
                enabled: true,
                launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                    issue_number: 4168,
                    window_id: "closed-tab::holder".into(),
                }],
                ..Default::default()
            };
            crate::save_scheduler_prefs(&path, &saved).unwrap();
            let failover = || {
                crate::cli::run_collect(
                    &mut crate::cli::TestEnv::new(root.clone()),
                    crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorFailover {
                        project_root: Some(root.clone()),
                        number: 4168,
                        reason: "the provider is at its limit".into(),
                        claim_id: None,
                        delivery_id: None,
                        window_id: None,
                    }),
                )
            };
            let record = gwt_agent::runtime_state_path(sessions, &session.id);
            let mut unknown = runtime.clone();
            unknown
                .execution_identity
                .as_mut()
                .unwrap()
                .execution_binding
                .capability_generation += 1;
            unknown.save(&record).unwrap();
            let (code, output) = failover().unwrap();
            assert_eq!(code, 0, "{output}");
            let answer: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(answer["status"], "restarting");
            assert_eq!(answer["runtime_stop"], "unknown_process");
            assert!(answer["pane_teardown"]
                .as_str()
                .unwrap()
                .contains("pane.close"));
            let prefs = crate::load_scheduler_prefs(&path).unwrap();
            assert!(prefs.monitor_runtime_stop_requests.is_empty());

            crate::save_scheduler_prefs(&path, &saved).unwrap();
            runtime.save(&record).unwrap();
            let (code, output) = failover().unwrap();
            assert_eq!(code, 0, "{output}");
            let answer: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(answer["status"], "restarting");
            assert_eq!(answer["runtime_stop"], "requested");
            let prefs = crate::load_scheduler_prefs(&path).unwrap();
            assert!(prefs.launched_issues.is_empty());
            assert_eq!(prefs.monitor_runtime_stop_requests.len(), 1);
            assert!(entry.handle.try_wait().unwrap().is_none());
            assert!(super::stop_requested_runtimes(&root, std::slice::from_ref(entry)).unwrap());
            assert!(entry.handle.try_wait().unwrap().is_some());
        });
    }

    /// pm-agent FR-030, Issue #9844: a person carried the Issue on in a window
    /// of their own. The failover replaces the launch, not that person's agent.
    #[test]
    fn a_failover_spares_the_agent_that_a_person_carried_on_elsewhere() {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                session,
                entry,
                ..
            } = fixture;
            let root = project.path().to_path_buf();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            let saved = crate::SchedulerPrefs {
                enabled: true,
                launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                    issue_number: 4168,
                    window_id: "closed-tab::launched".into(),
                }],
                ..Default::default()
            };
            crate::save_scheduler_prefs(&path, &saved).unwrap();
            let mut workspace = crate::persistence::empty_workspace_state();
            let mut window = crate::persistence::default_workspace_state()
                .windows
                .remove(0);
            window.id = "a-persons-window".into();
            window.preset = crate::WindowPreset::Agent;
            window.session_id = Some(session.id.clone());
            window.linked_issue_number = Some(4168);
            workspace.windows.push(window);
            crate::persistence::save_workspace_state(
                &crate::persistence::workspace_state_path(&root),
                &workspace,
            )
            .unwrap();
            let (code, output) = crate::cli::run_collect(
                &mut crate::cli::TestEnv::new(root.clone()),
                crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorFailover {
                    project_root: Some(root.clone()),
                    number: 4168,
                    reason: "the provider is at its limit".into(),
                    claim_id: None,
                    delivery_id: None,
                    window_id: None,
                }),
            )
            .unwrap();
            assert_eq!(code, 0, "{output}");
            let answer: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(answer["status"], "restarting");
            assert_eq!(answer["runtime_stop"], "unknown_process");
            let prefs = crate::load_scheduler_prefs(&path).unwrap();
            assert!(prefs.monitor_runtime_stop_requests.is_empty());
            super::stop_requested_runtimes(&root, std::slice::from_ref(entry)).unwrap();
            assert!(entry.handle.try_wait().unwrap().is_none());
        });
    }

    /// Issue #9844: a waiting stop follows its process into the next
    /// generation, except the one that a saved agent switch proves by itself.
    #[test]
    fn a_waiting_stop_follows_its_process_into_the_next_generation() {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                session,
                runtime,
                ..
            } = fixture;
            let root = project.path().to_path_buf();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            let request = super::capture_stop_request(
                &root,
                4168,
                "closed-tab::holder",
                Some(&session.id),
                "2026-12-31T00:00:00Z",
            )
            .unwrap()
            .unwrap();
            let mut current = request.execution_identity.clone();
            current.execution_binding.capability_generation += 1;
            let mut record = runtime.clone();
            record.execution_identity = Some(current.clone());
            let carried = |saved: crate::SchedulerPrefs| {
                crate::save_scheduler_prefs(&path, &saved).unwrap();
                super::carry_stop_requests(&root, &current, &record).unwrap();
                super::carry_stop_requests(&root, &current, &record).unwrap();
                crate::load_scheduler_prefs(&path)
                    .unwrap()
                    .monitor_runtime_stop_requests
            };
            let waits = crate::SchedulerPrefs {
                monitor_runtime_stop_requests: vec![request.clone()],
                ..Default::default()
            };
            assert_eq!(
                carried(waits.clone()),
                [
                    request.clone(),
                    crate::scheduler::SchedulerRuntimeStopRequest {
                        execution_identity: current.clone(),
                        ..request.clone()
                    }
                ]
            );
            let mut other = request.clone();
            other.runtime_incarnation += 1;
            assert_eq!(
                carried(crate::SchedulerPrefs {
                    monitor_runtime_stop_requests: vec![other.clone()],
                    ..Default::default()
                }),
                [other],
                "another process of the same Session"
            );
            let intent = serde_json::from_value(serde_json::json!({
                "request": {"operation_id":"switch","member_id":"member","expected_roster_revision":1,"target_issue_number":4169},
                "source": {"assignment":{"reservation_id":"reservation","session_id":request.session_id,"issue_number":4168,"host_id":crate::process::current_hostname(),"host_pid":request.host_pid,"host_started_at":request.host_started_at},
                    "window_id":request.window_id,"claim_id":"claim","confirmation":{"window_id":request.window_id,"claim_id":"claim","confirmed_at":"2026-10-25T00:00:00Z"}},
                "stage":"stopping_current", "runtime_stop":request,
                "checkpoint":{"verified_head":"1111111111111111111111111111111111111111","work_id":"work","board_entry_id":"board"}
            }))
            .unwrap();
            let switching = crate::SchedulerPrefs {
                agent_switch_intents: [("switch".to_string(), intent)].into(),
                ..waits
            };
            assert_eq!(carried(switching), vec![request.clone()]);
        });
    }

    /// issue-monitor-autonomous-mode AC-183: a person's stop ends exactly the
    /// runtime of that task, takes it out of the queue and says who did it.
    #[test]
    fn a_task_stopped_by_a_person_ends_and_stays_out_of_the_queue() {
        use crate::scheduler::{TaskStopActor, TaskStopHow, TaskStopNext};
        with_stop_fixture(|fixture| {
            let StopFixture { project, entry, .. } = fixture;
            let root = project.path().to_path_buf();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            let window = "closed-tab::holder";
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    enabled: true,
                    launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                        issue_number: 4168,
                        window_id: window.into(),
                    }],
                    ..Default::default()
                },
            );
            monitor.terminal_queue_push(&[4168], "pm", "2026-12-26T00:00:00Z");
            crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
            let stop = |number| {
                crate::cli::stop_task_launch(
                    &root,
                    number,
                    TaskStopHow::Now,
                    TaskStopNext::Hold,
                    Some("wrong plan"),
                )
            };
            assert_eq!(stop(4169), Ok(false), "no launch of the queue runs it");
            assert_eq!(stop(4168), Ok(true));

            let monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::load_scheduler_prefs(&path).unwrap(),
            );
            assert!(monitor.local_terminal_queue_numbers().is_empty());
            let [stopped] = monitor.task_stop_views().try_into().unwrap();
            assert_eq!(stopped.by, Some(TaskStopActor::Person));
            assert_eq!(stopped.reason.as_deref(), Some("wrong plan"));
            assert!(super::stop_requested_runtimes(&root, std::slice::from_ref(entry)).unwrap());
            assert!(entry.handle.try_wait().unwrap().is_some());
        });
    }

    /// issue-monitor-autonomous-mode AC-183: while a task waits for a free
    /// account no process runs. “Stop now, and to the front” still takes its
    /// launch back; the guard on memory has nothing to end there.
    #[test]
    fn a_waiting_task_without_a_process_goes_to_the_front() {
        use crate::scheduler::{TaskStopHow, TaskStopNext};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                launched_issues: vec![crate::scheduler::SchedulerLaunchedIssue {
                    issue_number: 41,
                    window_id: "tab::waits".into(),
                }],
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[42, 41], "pm", "2026-12-26T00:00:00Z");
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        let target = crate::SchedulerStopTarget {
            issue_number: 41,
            claim_id: None,
            delivery_id: None,
            window_id: Some("tab::waits".into()),
        };
        assert!(!crate::cli::issue::suspend_launch_for_memory(&root, &target).unwrap());
        assert_eq!(
            crate::cli::stop_task_launch(
                &root,
                41,
                TaskStopHow::Now,
                TaskStopNext::QueueFront,
                None
            ),
            Ok(true)
        );
        let monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::load_scheduler_prefs(&path).unwrap(),
        );
        assert!(!monitor.launch_identity(41).active);
        assert_eq!(monitor.local_terminal_queue_numbers(), [41, 42]);
        assert!(monitor.prefs().monitor_runtime_stop_requests.is_empty());
    }

    #[test]
    fn retained_runtime_stop_reaps_tree_and_preserves_active_execution() {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                sessions,
                owner,
                session,
                runtime,
                entry,
                child_pid,
                root_exit_file,
            } = fixture;
            let owner = *owner;
            let path = crate::scheduler_prefs_path_for_repo_path(project.path());
            // A live launch can lose its canvas/ACK binding before an operator stop.
            let initial = crate::SchedulerPrefs {
                launching_issues: vec![crate::scheduler::SchedulerLaunchingIssue {
                    issue_number: 4168,
                    claimed_at: None,
                }],
                ..Default::default()
            };
            crate::save_scheduler_prefs(&path, &initial).unwrap();
            let mut stale =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), initial);
            let before =
                execution_state::load_owner_generation_ledger(project.path(), owner).unwrap();
            let mut env = crate::cli::TestEnv::new(project.path().into());
            let stop = || {
                crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorStop {
                    project_root: Some(project.path().into()),
                    number: 4168,
                    reason: "stop the detached runtime".into(),
                    remove_from_queue: true,
                    claim_id: None,
                    delivery_id: None,
                    window_id: None,
                })
            };
            let (code, output) = crate::cli::run_collect(&mut env, stop()).unwrap();
            assert_eq!(code, 0, "{output}");
            let output: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(output["runtime_stop"], "requested");
            assert_eq!(
                output["runtime_target_source"],
                "unique_current_execution_holder"
            );
            let prefs = crate::load_scheduler_prefs(&path).unwrap();
            assert_eq!(prefs.monitor_runtime_stop_requests.len(), 1);
            let request = prefs.monitor_runtime_stop_requests[0].clone();
            let switch_operation = "a283fc81-50bc-47d2-b65f-55a515815231";
            // A requested stop is deliberately not an exit acknowledgement.
            let switch_intent = serde_json::from_value(serde_json::json!({
                "request": {"operation_id":switch_operation,"member_id":"member","expected_roster_revision":1,"target_issue_number":4169},
                "source": {"assignment":{"reservation_id":"reservation","session_id":request.session_id,"issue_number":4168,"host_id":crate::process::current_hostname(),"host_pid":request.host_pid,"host_started_at":request.host_started_at},
                    "window_id":request.window_id,"claim_id":"claim","confirmation":{"window_id":request.window_id,"claim_id":"claim","confirmed_at":"2026-10-25T00:00:00Z"}},
                "stage":"stopping_current", "runtime_stop":request,
                "checkpoint":{"verified_head":"1111111111111111111111111111111111111111","work_id":"work","board_entry_id":"board"}
            })).unwrap();
            let mut prefs = prefs;
            prefs
                .agent_switch_intents
                .insert(switch_operation.into(), switch_intent);
            crate::save_scheduler_prefs(&path, &prefs).unwrap();
            assert!(
                request.window_id.is_empty(),
                "window identity is diagnostic only"
            );
            stale.rebase_daemon_driver_prefs(&prefs);
            crate::save_scheduler_prefs(&path, &stale.prefs()).unwrap();
            assert_eq!(
                crate::load_scheduler_prefs(&path)
                    .unwrap()
                    .monitor_runtime_stop_requests,
                vec![request.clone()]
            );
            let reconcile = |entry: &RegisteredMonitorRuntime| {
                let inventory = crate::session_inventory::ProjectSessionCensus::capture(sessions)
                    .observe(project.path());
                super::reconcile_project(
                    project.path(),
                    sessions,
                    std::slice::from_ref(entry),
                    &inventory,
                )
                .unwrap();
            };
            // An old request never targets a different registration incarnation.
            let mut successor = entry.clone();
            successor.registration.incarnation = 8;
            reconcile(&successor);
            assert!(entry.handle.try_wait().unwrap().is_none());
            for mismatch in ["child", "host", "identity", "incarnation"] {
                let mut changed = request.clone();
                match mismatch {
                    "child" => changed.child_started_at += 1,
                    "host" => changed.host_started_at += 1,
                    "identity" => {
                        changed
                            .execution_identity
                            .execution_binding
                            .capability_generation += 1
                    }
                    _ => changed.runtime_incarnation += 1,
                }
                let mut prefs = crate::load_scheduler_prefs(&path).unwrap();
                prefs.monitor_runtime_stop_requests = vec![changed];
                crate::save_scheduler_prefs(&path, &prefs).unwrap();
                reconcile(entry);
                assert!(
                    entry.handle.try_wait().unwrap().is_none(),
                    "{mismatch} mismatch killed PTY"
                );
                assert!(
                    !crate::load_scheduler_prefs(&path)
                        .unwrap()
                        .agent_switch_intents[switch_operation]
                        .runtime_exit_confirmed
                );
            }
            let mut prefs = crate::load_scheduler_prefs(&path).unwrap();
            prefs.monitor_runtime_stop_requests = vec![request];
            // A prior cleanup attempt may have left its outcome unknown.
            prefs
                .agent_switch_intents
                .get_mut(switch_operation)
                .unwrap()
                .stage = crate::scheduler::AgentSwitchStage::Unknown;
            crate::save_scheduler_prefs(&path, &prefs).unwrap();
            let process_alive = || is_process_alive(*child_pid);
            // The leader can exit, and its exit observer can persist Stopped, before
            // the next host worker tick. Its child still belongs to the captured PTY.
            std::fs::write(root_exit_file, b"exit").unwrap();
            // test-hygiene: allow-wall-clock-deadline Bound actual PTY leader exit before driving the retained-host tick.
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while entry.handle.try_wait().unwrap().is_none() {
                assert!(
                    // test-hygiene: allow-wall-clock-deadline Real leader exit is the process-lifecycle contract under test.
                    std::time::Instant::now() < deadline,
                    "PTY leader did not exit"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(process_alive(), "fixture child exited with its leader");
            runtime.status = AgentStatus::Stopped;
            runtime
                .save(&gwt_agent::runtime_state_path(sessions, &session.id))
                .unwrap();
            session.status = AgentStatus::Stopped;
            session.save(sessions).unwrap();
            // No window or GUI registry is available: drive the actual retained tick.
            let mut retained =
                BTreeMap::from([((entry.registration.window_id.clone(), 7), entry.clone())]);
            reconcile_retained_projects(
                &BTreeMap::from([(project.path().into(), sessions.clone())]),
                &mut retained,
            )
            .unwrap();
            // test-hygiene: allow-wall-clock-deadline Bound the real OS descendant exit after the host's captured-tree cleanup.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            // test-hygiene: allow-wall-clock-deadline Observe process exit directly; elapsed time only caps a failed fixture.
            while process_alive() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(
                !process_alive(),
                "retained stop left descendant {child_pid} alive"
            );
            assert!(
                crate::load_scheduler_prefs(&path)
                    .unwrap()
                    .agent_switch_intents[switch_operation]
                    .runtime_exit_confirmed,
                "only the owning Host's exact kill/reap can acknowledge switch exit"
            );
            assert_eq!(
                Session::load(&sessions.join("holder.toml")).unwrap().status,
                AgentStatus::Stopped
            );
            let (code, output) = crate::cli::run_collect(&mut env, stop()).unwrap();
            assert_eq!(code, 0, "{output}");
            let output: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(
                output["generation_release"], "held",
                "repeated stop must retain the Active contract"
            );
            assert_eq!(
                execution_state::load_owner_generation_ledger(project.path(), owner).unwrap(),
                before,
                "runtime stop must leave Active ECR unchanged"
            );
            assert_eq!(
                crate::SchedulerState::with_prefs(
                    crate::SchedulerConfig::default(),
                    crate::load_scheduler_prefs(&path).unwrap()
                )
                .active_count(),
                0
            );
        });
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CompletionTiming {
        Never,
        BeforeStop,
        AfterStop,
    }

    fn assert_stop_request_kills_live_tree(timing: CompletionTiming) {
        with_stop_fixture(|fixture| {
            let StopFixture {
                project,
                sessions,
                owner,
                session,
                entry,
                child_pid,
                root_exit_file,
                ..
            } = fixture;
            let complete = || {
                assert!(matches!(
                    execution_state::settle(
                        project.path(),
                        &session.id,
                        execution_state::ExecutionSettlement::Completed
                    )
                    .unwrap(),
                    execution_state::SettleResult::Settled(_)
                ));
            };
            if timing == CompletionTiming::BeforeStop {
                complete();
            }
            let prefs_path = crate::scheduler_prefs_path_for_repo_path(project.path());
            crate::save_scheduler_prefs(
                &prefs_path,
                &crate::SchedulerPrefs {
                    launched_issues: vec![crate::SchedulerLaunchedIssue {
                        issue_number: owner.number,
                        window_id: entry.registration.window_id.clone(),
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
            let mut env = crate::cli::TestEnv::new(project.path().into());
            let (code, output) = crate::cli::run_collect(
                &mut env,
                crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorStop {
                    project_root: Some(project.path().into()),
                    number: owner.number,
                    reason: "stop the live tree".into(),
                    remove_from_queue: true,
                    claim_id: None,
                    delivery_id: None,
                    window_id: Some(entry.registration.window_id.clone()),
                }),
            )
            .unwrap();
            assert_eq!(code, 0, "{output}");
            let output: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(
                output["runtime_stop"], "requested",
                "a Completed execution can still own a live launch"
            );
            if timing == CompletionTiming::AfterStop {
                complete();
            }
            let before =
                execution_state::load_owner_generation_ledger(project.path(), *owner).unwrap();
            assert!(!root_exit_file.exists(), "the leader must not exit itself");
            assert!(entry.handle.try_wait().unwrap().is_none());
            assert!(is_process_alive(*child_pid));
            // Call the request handler directly: the ordinary exited-leader
            // prune path cannot make this test pass in place of request dispatch.
            assert!(
                stop_requested_runtimes(project.path(), std::slice::from_ref(entry)).unwrap(),
                "the accepted request must stop its still-live leader"
            );
            assert!(
                entry.handle.try_wait().unwrap().is_some(),
                "stop left its leader alive"
            );
            assert!(
                !entry.handle.stopped_by_finalizer(),
                "operator Stop must leave the diagnostic pane available"
            );
            assert!(
                !is_process_alive(*child_pid),
                "stop left its descendant alive"
            );
            let stopped = Session::load(&sessions.join(format!("{}.toml", session.id))).unwrap();
            assert_eq!(stopped.status, AgentStatus::Stopped);
            assert!(!stopped.restore_window_on_startup);
            assert_eq!(
                execution_state::load_owner_generation_ledger(project.path(), *owner).unwrap(),
                before,
                "runtime cleanup must preserve execution lifecycle"
            );
        });
    }

    #[test]
    fn monitor_stop_request_kills_a_live_leader_and_child() {
        assert_stop_request_kills_live_tree(CompletionTiming::Never);
    }

    #[test]
    fn monitor_stop_captures_a_completed_launch_with_a_live_tree() {
        assert_stop_request_kills_live_tree(CompletionTiming::BeforeStop);
    }

    #[test]
    fn monitor_stop_request_survives_execution_completion() {
        assert_stop_request_kills_live_tree(CompletionTiming::AfterStop);
    }

    #[test]
    fn reaped_leader_keeps_capacity_until_captured_tree_exit_is_confirmed() {
        with_stop_fixture(|fixture| {
            fixture.entry.handle.kill().unwrap();
            fixture.entry.handle.wait().unwrap();
            let entries = std::slice::from_ref(&fixture.entry);
            assert_eq!(
                super::counts(entries),
                BTreeMap::from([(fixture.owner.number, 1)]),
                "a reaped leader does not prove its captured tree exited"
            );
            assert!(crate::session_finalizer::kill_and_reap(
                &fixture.entry.handle,
                &fixture.entry.registration.window_id,
            )
            .unwrap());
            assert!(
                super::counts(entries).is_empty(),
                "capacity is released after captured-tree exit is confirmed"
            );
        });
    }

    #[test]
    fn failed_stop_authority_keeps_runtime_and_accounting_running() {
        with_stop_fixture(|fixture| {
            let request = super::capture_stop_request(
                fixture.project.path(),
                fixture.owner.number,
                "",
                None,
                "2026-01-01T00:00:00Z",
            )
            .unwrap()
            .unwrap();
            let prefs_path = crate::scheduler_prefs_path_for_repo_path(fixture.project.path());
            crate::save_scheduler_prefs(
                &prefs_path,
                &crate::SchedulerPrefs {
                    monitor_runtime_stop_requests: vec![request.clone()],
                    ..Default::default()
                },
            )
            .unwrap();
            let trusted =
                crate::cli::trusted_store::trusted_dir_for_worktree(fixture.project.path())
                    .unwrap();
            let broken_ledger = trusted
                .parent()
                .unwrap()
                .join("execution-owners")
                .join(format!("owner-{}", fixture.owner.number))
                .join("generation-ledger.json");
            std::fs::write(broken_ledger, b"invalid owner ledger").unwrap();
            let session_path = fixture
                .sessions
                .join(format!("{}.toml", fixture.session.id));
            let session_before = std::fs::read(&session_path).unwrap();
            let inventory =
                crate::session_inventory::ProjectSessionCensus::capture(&fixture.sessions)
                    .observe(fixture.project.path());
            super::reconcile_project(
                fixture.project.path(),
                &fixture.sessions,
                std::slice::from_ref(&fixture.entry),
                &inventory,
            )
            .expect("one failed stop must not abort accounting");
            assert!(
                fixture.entry.handle.try_wait().unwrap().is_none(),
                "unknown authority must retain its captured runtime"
            );
            assert_eq!(std::fs::read(session_path).unwrap(), session_before);
            let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
            assert_eq!(prefs.monitor_runtime_stop_requests, vec![request]);
            let host = prefs
                .monitor_runtime_counts
                .values()
                .find(|host| host.host_pid == std::process::id())
                .expect("fresh host accounting");
            assert_eq!(host.counts, BTreeMap::from([(fixture.owner.number, 1)]));
        });
    }
}
