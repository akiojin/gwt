//! Startup restore waits (Issue #8938, owner ruling 86).
//!
//! A restarted host publishes a canvas without the previous host's windows
//! long before it reaches its automatic restores. The acknowledged-window
//! deadline used to requeue those seats in between, and the restore was then
//! refused as `no_monitor_row`. A seat whose saved evidence matches exactly
//! keeps its row for a fixed time measured from the host's start.

use super::*;
use std::path::PathBuf;

/// How long after the new host started an exact candidate may wait.
const RESTORE_WAIT_SECS: i64 = 300;

/// Everything that must stay identical between the first absence judgement and
/// the restore itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerRestoreCandidate {
    pub window_id: String,
    pub claim_id: String,
    pub confirmed_at: String,
    pub session_id: String,
    pub generation_id: String,
    pub worktree: PathBuf,
    pub agent_member_id: String,
}

impl SchedulerRestoreCandidate {
    fn is_for_same_launch(&self, other: &Self) -> bool {
        self.window_id == other.window_id
            && self.claim_id == other.claim_id
            && self.confirmed_at == other.confirmed_at
    }

    fn is_for(&self, ack: &SchedulerLaunchConfirmation) -> bool {
        self.window_id == ack.window_id
            && Some(&self.claim_id) == ack.claim_id.as_ref()
            && self.confirmed_at == ack.confirmed_at
    }
}

/// What a restore under way leaves unchanged while it replaces the reservation
/// and the Session of its seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RestoringSeat {
    generation_id: String,
    worktree: PathBuf,
    agent_member_id: String,
}

impl RestoringSeat {
    fn continues(&self, candidate: &SchedulerRestoreCandidate) -> bool {
        self.generation_id == candidate.generation_id
            && self.worktree == candidate.worktree
            && self.agent_member_id == candidate.agent_member_id
    }
}

/// The saved evidence of one launch; `None` means it was read and refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ObservedSeat {
    ack: SchedulerLaunchConfirmation,
    candidate: Option<SchedulerRestoreCandidate>,
    restoring: Option<RestoringSeat>,
}

/// One seat waiting for its restore. The deadline is written once per
/// candidate; a rescan or another restart never moves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerRestoreWait {
    pub candidate: SchedulerRestoreCandidate,
    pub expires_at: String,
    /// Why the wait ended. Kept with its launch so it cannot start again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    /// When the canvas showed the restored window, if that ended the wait. An
    /// automatic restore keeps its ACK, so a host started later may wait again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_at: Option<String>,
    /// When the restore passed its second match. Until its window shows, the
    /// restore of that host changes the evidence itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admitted_at: Option<String>,
    /// The exact process that passed it. No other host continues that restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admitted_by: Option<RestoreHost>,
}

/// One incarnation of a gwt host process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreHost {
    pub pid: u32,
    pub started_at: u64,
}

impl RestoreHost {
    fn current() -> Option<Self> {
        let pid = std::process::id();
        Some(Self {
            pid,
            started_at: crate::process::host_process_start_time(pid)?,
        })
    }
}

impl SchedulerRestoreWait {
    fn is_open_at(&self, now: &str) -> bool {
        self.released.is_none()
            && parse_rfc3339_utc(now)
                .zip(parse_rfc3339_utc(&self.expires_at))
                .is_some_and(|(now, expires)| now < expires)
    }

    /// Whether this process, started at `started`, restored the seat. Start
    /// times only have a resolution of seconds, so an admission by another
    /// host rules it out; a restore by hand records no admission.
    fn restored_by_this_host(&self, started: gwt_core::timestamp::UtcTimestamp) -> bool {
        self.restored_at
            .as_deref()
            .and_then(parse_rfc3339_utc)
            .is_some_and(|restored| restored >= started)
            && (self.admitted_by.is_none() || self.admitted_by == RestoreHost::current())
    }

    /// Whether this wait ended in a restore before the host whose own waits
    /// expire at `expires_at` started.
    fn restored_before_host_of(&self, expires_at: &str) -> bool {
        self.restored_at
            .as_deref()
            .and_then(parse_rfc3339_utc)
            .zip(parse_rfc3339_utc(expires_at))
            .is_some_and(|(restored, expires)| {
                restored
                    .checked_add(time::Duration::seconds(RESTORE_WAIT_SECS))
                    .is_some_and(|earliest| earliest < expires)
            })
    }
}

/// Wall-clock start of this process.
fn this_host_started_at() -> Option<gwt_core::timestamp::UtcTimestamp> {
    let started = crate::process::host_process_start_epoch_secs(std::process::id())?;
    gwt_core::timestamp::UtcTimestamp::from_unix_seconds(i64::try_from(started).ok()?)
}

/// The saved window of a launch. A restore gives the Session a window with
/// another ID, and the launch names the new one only at a later look, so the
/// next host may find that window alone.
fn saved_window(
    root: &Path,
    window_id: &str,
    restored: Option<&str>,
) -> Option<crate::PersistedWindowState> {
    let mut windows = crate::load_workspace_state(&crate::workspace_state_path(root))
        .ok()?
        .windows;
    let at = windows
        .iter()
        .position(|row| row.id == window_id)
        .or_else(|| {
            let restored = restored?;
            windows
                .iter()
                .position(|row| row.session_id.as_deref() == Some(restored))
        })?;
    Some(windows.swap_remove(at))
}

/// Read the saved evidence of one acknowledged launch. Every fact is required:
/// an unreadable or absent one, as in records written before it existed, is no
/// candidate. `recorded` is the open wait this reading continues, if any, and
/// `restored` the Session an earlier host already restored for this launch.
fn read_candidate(
    root: &Path,
    issue_number: u64,
    ack: &SchedulerLaunchConfirmation,
    roster: Option<&crate::agent_names::AgentRoster>,
    recorded: Option<&SchedulerRestoreCandidate>,
    restored: Option<&str>,
) -> Option<SchedulerRestoreCandidate> {
    use crate::cli::execution_state::{
        execution_binding_authorizes_current_generation, ExecutionControlStatus, ExecutionOwnerKey,
        ExecutionOwnerKind,
    };
    let claim_id = ack.claim_id.clone()?;
    let project = gwt_core::paths::project_scope_hash(root).to_string();
    let (scope, raw_window) = scheduler_qualified_window_id(&ack.window_id)?;
    if scope != project {
        return None;
    }
    let row = saved_window(root, raw_window, restored)?;
    let session_id = row.session_id?;
    if row.linked_issue_number != Some(issue_number)
        || row.status == WindowState::Error
        || gwt_agent::validate_session_id_path_component(&session_id).is_err()
    {
        return None;
    }
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()?;
    if session.id != session_id
        || session.linked_issue_number != Some(issue_number)
        || session.repo_hash.as_deref() != Some(project.as_str())
        || session.launch_route != gwt_agent::LaunchRoute::Autonomous
        || session.review_dispatch
        || !session.restore_window_on_startup
        || session.exact_resume_session_id().is_none()
    {
        return None;
    }
    let agent_member_id = session.agent_member_id.clone()?;
    if !seat_is_unchanged(
        roster?,
        &project,
        issue_number,
        &agent_member_id,
        Some(&session_id),
        recorded.is_some(),
    ) {
        return None;
    }
    let worktree = dunce::canonicalize(&session.worktree_path).ok()?;
    let binding = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .ok()??
        .execution_binding;
    let kind = match binding.owner_kind.as_str() {
        "issue" => ExecutionOwnerKind::Issue,
        "spec" => ExecutionOwnerKind::Spec,
        _ => return None,
    };
    let owner = ExecutionOwnerKey {
        kind,
        number: issue_number,
    };
    let unfinished = binding.owner_number == issue_number
        && execution_binding_authorizes_current_generation(
            &worktree,
            owner,
            &session_id,
            &binding.identity,
        )
        .ok()?
        && crate::cli::execution_state::load(&worktree).ok()??.status
            == ExecutionControlStatus::Active;
    unfinished.then(|| SchedulerRestoreCandidate {
        window_id: ack.window_id.clone(),
        claim_id,
        confirmed_at: ack.confirmed_at.clone(),
        session_id,
        generation_id: binding.identity.generation_id,
        worktree,
        agent_member_id,
    })
}

/// Read what must still hold while a restore that passed its second match is
/// under way: the unfinished generation, and the same member on the Issue. The
/// restored Session takes the same generation over, so its ID may differ.
fn read_restoring_seat(
    root: &Path,
    issue_number: u64,
    ack: &SchedulerLaunchConfirmation,
    roster: Option<&crate::agent_names::AgentRoster>,
    restored: Option<&str>,
) -> Option<RestoringSeat> {
    use crate::cli::execution_state::{self, ExecutionControlStatus};
    let project = gwt_core::paths::project_scope_hash(root).to_string();
    let (_, raw_window) = scheduler_qualified_window_id(&ack.window_id)?;
    let row = saved_window(root, raw_window, restored)?;
    let load = |session_id: &str| {
        gwt_agent::validate_session_id_path_component(session_id).ok()?;
        gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        )
        .ok()
        .filter(|session| session.linked_issue_number == Some(issue_number))
    };
    let worktree = dunce::canonicalize(load(&row.session_id?)?.worktree_path).ok()?;
    let owner = execution_state::current_generation_owner(&worktree).ok()??;
    let execution = execution_state::load(&worktree).ok()??;
    if owner.number != issue_number || execution.status != ExecutionControlStatus::Active {
        return None;
    }
    let generation_id = execution_state::current_execution_binding(&worktree, owner)
        .ok()??
        .generation_id;
    let agent_member_id = load(&execution.primary_session_id)?.agent_member_id?;
    seat_is_unchanged(
        roster?,
        &project,
        issue_number,
        &agent_member_id,
        None,
        true,
    )
    .then_some(RestoringSeat {
        generation_id,
        worktree,
        agent_member_id,
    })
}

/// The seat still belongs to `member_id`. A wait starts only from the exact
/// reservation of this Session. Restoring any other seat frees every dead
/// reservation, so a wait that already matched one continues without it for as
/// long as the member took no other work. Without a `session_id` any Session of
/// that member may hold the reservation.
fn seat_is_unchanged(
    roster: &crate::agent_names::AgentRoster,
    project: &str,
    issue_number: u64,
    member_id: &str,
    session_id: Option<&str>,
    matched_before: bool,
) -> bool {
    let holds_issue = |member: &crate::agent_names::AgentMember| {
        member.assignment.as_ref().is_some_and(|assignment| {
            assignment.role == crate::agent_names::AgentAssignmentRole::Implementation
                && assignment.issue_number == Some(issue_number)
                && assignment.project_key.as_deref() == Some(project)
        })
    };
    roster
        .members
        .iter()
        .all(|member| member.agent_member_id == member_id || !holds_issue(member))
        && roster
            .members
            .iter()
            .find(|member| member.agent_member_id == member_id)
            .is_some_and(|member| match member.assignment.as_ref() {
                Some(assignment) => {
                    holds_issue(member)
                        && session_id.is_none_or(|id| assignment.session_id.as_deref() == Some(id))
                }
                None => {
                    matched_before
                        && member.last_issue_number == Some(issue_number)
                        && member.last_owner_project_key.as_deref() == Some(project)
                }
            })
}

/// Record that the seats of `refused` (Session ID, reason) are not restored by
/// this host. An open wait ends; a seat whose wait has not started yet gets an
/// ended one, so the refusal also holds when it comes first.
pub fn refuse_issue_restores(root: &Path, refused: &[(String, String)]) -> io::Result<()> {
    let path = scheduler_prefs_path_for_repo_path(root);
    let prefs = load_scheduler_prefs(&path)?;
    let reason_for = |session_id: &str| {
        refused
            .iter()
            .find(|(refused, _)| refused == session_id)
            .map(|(_, code)| format!("restore refused: {code}"))
    };
    let monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
    let expires_at = gwt_core::timestamp::UtcTimestamp::now()
        .checked_add(time::Duration::seconds(RESTORE_WAIT_SECS))
        .ok_or_else(|| io::Error::other("restore deadline is out of range"))?
        .to_rfc3339();
    // Read the evidence before the prefs lock is taken.
    let ended: Vec<_> = monitor
        .launched_windows
        .keys()
        .filter(|issue| {
            monitor
                .recorded_restore_wait(**issue)
                .is_none_or(|wait| wait.restored_at.is_some())
        })
        .filter_map(|&issue| {
            let ack = monitor.acknowledged_launch(issue)?;
            let candidate = read_candidate(
                root,
                issue,
                ack,
                monitor.agent_roster.as_ref(),
                None,
                monitor.restored_session(issue),
            )?;
            let released = Some(reason_for(&candidate.session_id)?);
            Some((
                issue,
                SchedulerRestoreWait {
                    candidate,
                    expires_at: expires_at.clone(),
                    released,
                    restored_at: None,
                    admitted_at: None,
                    admitted_by: None,
                },
            ))
        })
        .collect();
    let open = |wait: &SchedulerRestoreWait| {
        wait.released.is_none() && reason_for(&wait.candidate.session_id).is_some()
    };
    if ended.is_empty() && !monitor.restore_waits.values().any(open) {
        return Ok(());
    }
    try_mutate_scheduler_prefs(&path, |prefs| {
        for (issue, wait) in ended {
            let current = prefs.restore_waits.get(&issue);
            if current.is_none_or(|current| {
                current.restored_at.is_some()
                    || !current.candidate.is_for_same_launch(&wait.candidate)
            }) {
                prefs.restore_waits.insert(issue, wait);
            }
        }
        for wait in prefs.restore_waits.values_mut().filter(|wait| open(wait)) {
            wait.released = reason_for(&wait.candidate.session_id);
        }
        Ok(())
    })
    .map(|_| ())
}

/// The second match, immediately before the restore starts, for the seat of
/// `issue_number` as `monitor` read it. From here on the restore itself
/// replaces the reservation and the Session, so passing is recorded: it must
/// not be mistaken for a change of the seat before the window shows.
pub(crate) fn admit_issue_restore(
    root: &Path,
    monitor: &SchedulerState,
    issue_number: u64,
) -> io::Result<bool> {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let now_text = now.to_rfc3339();
    if !monitor.restore_wait_admits(root, issue_number, &now_text) {
        return Ok(false);
    }
    let Some(ack) = monitor.acknowledged_launch(issue_number) else {
        return Ok(true);
    };
    // Issue #8949: this host already restored the seat, so there is nothing to
    // wait for. The reservation check decides about the request.
    if monitor
        .recorded_restore_wait(issue_number)
        .zip(this_host_started_at())
        .is_some_and(|(wait, started)| wait.restored_by_this_host(started))
    {
        return Ok(true);
    }
    let open = monitor
        .restore_wait(issue_number)
        .filter(|wait| wait.released.is_none())
        .cloned();
    // A restore may be ahead of the first absence judgement. The project owner
    // that prepares it also publishes the canvas, so this process is the host.
    let admitted = open.or_else(|| {
        if monitor
            .recorded_restore_wait(issue_number)
            .is_some_and(|wait| wait.restored_at.is_none())
        {
            return None;
        }
        let started = this_host_started_at()?;
        let expires = started.checked_add(time::Duration::seconds(RESTORE_WAIT_SECS))?;
        if parse_rfc3339_utc(&ack.confirmed_at)? >= started || now >= expires {
            return None;
        }
        Some(SchedulerRestoreWait {
            candidate: read_candidate(
                root,
                issue_number,
                ack,
                monitor.agent_roster.as_ref(),
                None,
                monitor.restored_session(issue_number),
            )?,
            expires_at: expires.to_rfc3339(),
            released: None,
            restored_at: None,
            admitted_at: None,
            admitted_by: None,
        })
    });
    let Some(mut admitted) = admitted else {
        return Ok(true);
    };
    admitted.admitted_at = Some(now_text.clone());
    admitted.admitted_by = RestoreHost::current();
    try_mutate_scheduler_prefs(&scheduler_prefs_path_for_repo_path(root), |prefs| {
        match prefs.restore_waits.get_mut(&issue_number) {
            Some(wait)
                if wait.candidate.is_for_same_launch(&admitted.candidate)
                    && !wait.restored_before_host_of(&admitted.expires_at) =>
            {
                // The wait may have ended or started since it was read.
                if wait.candidate != admitted.candidate || !wait.is_open_at(&now_text) {
                    return Ok(false);
                }
                wait.admitted_at = admitted.admitted_at;
                wait.admitted_by = admitted.admitted_by;
            }
            _ => {
                prefs.restore_waits.insert(issue_number, admitted);
            }
        }
        Ok(true)
    })
    .map(|(_, admitted)| admitted)
}

/// A usage limit takes a task off its launch, and the next look gives it back to
/// the agent that waits in its window. A gwt that ended in between left nobody
/// to look, so the restore of that window gives the task back. Answers whether
/// it did.
pub(crate) fn take_back_seat_at_a_limit(
    root: &Path,
    window_id: &str,
    row: &crate::PersistedWindowState,
) -> io::Result<bool> {
    let Some(issue) = row.linked_issue_number.filter(|_| row.at_limit) else {
        return Ok(false);
    };
    try_mutate_scheduler_prefs(&scheduler_prefs_path_for_repo_path(root), |prefs| {
        let mut monitor =
            SchedulerState::with_prefs(super::SchedulerConfig::default(), prefs.clone());
        let taken = monitor.waits_at_a_limit_since_its_launch(issue, window_id);
        if taken {
            monitor.readopt_live_launch(issue, window_id);
            *prefs = monitor.prefs();
        }
        Ok(taken)
    })
    .map(|(_, taken)| taken)
}

impl SchedulerState {
    /// Wall-clock start of the exact host that published the current canvas.
    fn canvas_host_started_at(&self) -> Option<gwt_core::timestamp::UtcTimestamp> {
        let (pid, identity) = self.window_snapshot_host?;
        if crate::process::host_process_start_time(pid) != Some(identity) {
            return None;
        }
        let started = crate::process::host_process_start_epoch_secs(pid)?;
        gwt_core::timestamp::UtcTimestamp::from_unix_seconds(i64::try_from(started).ok()?)
    }

    /// Whether a usage limit took `issue_number` off its launch in `window_id`,
    /// and nothing was started for it since.
    fn waits_at_a_limit_since_its_launch(&self, issue_number: u64, window_id: &str) -> bool {
        let held = self
            .autonomous_record(issue_number)
            .is_some_and(|record| record.retry_hold_provider.is_some());
        let own_claim = self
            .launch_confirmations
            .get(&issue_number)
            .filter(|ack| scheduler_window_ids_match(&ack.window_id, window_id))
            .and_then(|ack| ack.claim_id.as_ref())
            .is_some_and(|claim_id| {
                self.claim_identities
                    .get(&issue_number)
                    .is_some_and(|own| own.claim_id == *claim_id)
            });
        let started_anew = self.active_launches.contains(&issue_number)
            || self.launched_windows.contains_key(&issue_number)
            || self
                .pending_launch_deliveries
                .iter()
                .any(|delivery| delivery.issue_number == issue_number)
            || self.pending_effects.iter().any(|effect| {
                matches!(
                    effect.payload,
                    SchedulerEffectPayload::AcquireClaim { issue_number: wanted, .. }
                        if wanted == issue_number
                )
            });
        held && own_claim && !started_anew
    }

    /// Whether the missing window of a seat that waits at a limit may still be
    /// restored. Its record then stays for [`take_back_seat_at_a_limit`].
    pub(super) fn limited_seat_may_be_restored(
        &self,
        issue_number: u64,
        window_id: &str,
        now: &str,
    ) -> bool {
        self.waits_at_a_limit_since_its_launch(issue_number, window_id)
            && self
                .launch_confirmations
                .get(&issue_number)
                .is_some_and(|launch| self.restore_deadline_of(launch, now).is_some())
    }

    /// The acknowledged launch that still binds `issue_number`'s window.
    fn acknowledged_launch(&self, issue_number: u64) -> Option<&SchedulerLaunchConfirmation> {
        self.launch_confirmations.get(&issue_number).filter(|ack| {
            self.active_launches.contains(&issue_number)
                && self.launched_windows.get(&issue_number) == Some(&ack.window_id)
                && self.launched_claims.get(&issue_number) == ack.claim_id.as_ref()
        })
    }

    /// The wait recorded for the launch that is bound now, ended or not.
    fn recorded_restore_wait(&self, issue_number: u64) -> Option<&SchedulerRestoreWait> {
        let ack = self.acknowledged_launch(issue_number)?;
        self.restore_waits
            .get(&issue_number)
            .filter(|wait| wait.candidate.is_for(ack))
    }

    /// The Session that a host restored, or still has to, for the launch that is
    /// bound now. After a restore its window is not the one the launch names.
    fn restored_session(&self, issue_number: u64) -> Option<&str> {
        self.recorded_restore_wait(issue_number)
            .filter(|wait| wait.released.is_none() || wait.restored_at.is_some())
            .map(|wait| wait.candidate.session_id.as_str())
    }

    /// The launch that holds the Session `session_id` since its last restore.
    pub(crate) fn issue_of_restored_session(&self, session_id: &str) -> Option<u64> {
        self.restore_waits
            .keys()
            .copied()
            .find(|issue| self.restored_session(*issue) == Some(session_id))
    }

    /// [`Self::recorded_restore_wait`] as far as it binds the current host: a
    /// restore that succeeded under an earlier host decides nothing here.
    fn restore_wait(&self, issue_number: u64) -> Option<&SchedulerRestoreWait> {
        self.recorded_restore_wait(issue_number).filter(|wait| {
            wait.restored_at.is_none()
                || self
                    .host_restore_deadline()
                    .is_none_or(|expires_at| !wait.restored_before_host_of(&expires_at))
        })
    }

    /// When the waits that start under the current host end.
    fn host_restore_deadline(&self) -> Option<String> {
        self.canvas_host_started_at()?
            .checked_add(time::Duration::seconds(RESTORE_WAIT_SECS))
            .map(|expires| expires.to_rfc3339())
    }

    /// When a wait that starts now would end: only for a launch acknowledged
    /// before the current host started, and only while that host is young.
    fn new_restore_wait_deadline(&self, issue_number: u64, now: &str) -> Option<String> {
        self.restore_deadline_of(self.acknowledged_launch(issue_number)?, now)
    }

    fn restore_deadline_of(
        &self,
        launch: &SchedulerLaunchConfirmation,
        now: &str,
    ) -> Option<String> {
        let confirmed = parse_rfc3339_utc(&launch.confirmed_at)?;
        let expires_at = self.host_restore_deadline()?;
        (confirmed < self.canvas_host_started_at()?
            && parse_rfc3339_utc(now)? < parse_rfc3339_utc(&expires_at)?)
        .then_some(expires_at)
    }

    /// Match the seats that could be waiting for a restore against their saved
    /// evidence. This reads files, so it runs before the prefs lock is taken
    /// and the judgement below only consumes the result. Only windows the
    /// current canvas lacks are read. The same pass notes whether the host that
    /// published the canvas is still there.
    pub fn observe_restore_candidates(&mut self, root: &Path) {
        self.window_snapshot_host_ended =
            self.window_snapshot_host.is_some_and(|(pid, identity)| {
                crate::process::host_process_start_time(pid) != Some(identity)
            });
        let Some(snapshot) = self.window_snapshot.as_ref() else {
            self.restore_candidates.clear();
            return;
        };
        self.restore_candidates = self
            .launched_windows
            .iter()
            .filter(|(_, bound)| {
                !snapshot
                    .windows
                    .iter()
                    .any(|pane| scheduler_window_ids_match(bound, &pane.window_id))
            })
            .map(|(issue, _)| *issue)
            .filter(|&issue| match self.restore_wait(issue) {
                Some(wait) => wait.released.is_none(),
                None => self
                    .new_restore_wait_deadline(issue, &snapshot.observed_at)
                    .is_some(),
            })
            .filter_map(|issue| Some((issue, self.acknowledged_launch(issue)?.clone())))
            .map(|(issue, ack)| {
                let recorded = self.restore_wait(issue).map(|wait| &wait.candidate);
                let roster = self.agent_roster.as_ref();
                let restored = self.restored_session(issue);
                let candidate = read_candidate(root, issue, &ack, roster, recorded, restored);
                // An admission may be on disk before this state adopts it.
                let restoring = read_restoring_seat(root, issue, &ack, roster, restored);
                let seat = ObservedSeat {
                    ack,
                    candidate,
                    restoring,
                };
                (issue, seat)
            })
            .collect();
    }

    /// Whether the missing window of `issue_number` is waiting for its restore,
    /// recording or ending the wait as the evidence says.
    pub(super) fn missing_window_awaits_restore(&mut self, issue_number: u64, now: &str) -> bool {
        // `None`: nothing was read for this launch.
        let observed = self.acknowledged_launch(issue_number).and_then(|ack| {
            self.restore_candidates
                .get(&issue_number)
                .filter(|observed| &observed.ack == ack)
                .cloned()
        });
        if let Some(wait) = self.restore_wait(issue_number) {
            if wait.released.is_some() {
                return false;
            }
            if !wait.is_open_at(now) {
                self.release_restore_wait(issue_number, "restore deadline reached");
                return false;
            }
            let under_way = self.restore_is_under_way(wait);
            if observed.is_some_and(|seat| {
                seat.candidate.as_ref() != Some(&wait.candidate)
                    && !(under_way
                        && seat
                            .restoring
                            .is_some_and(|restoring| restoring.continues(&wait.candidate)))
            }) {
                self.release_restore_wait(issue_number, "restore evidence changed");
                return false;
            }
            return true;
        }
        let Some(expires_at) = self.new_restore_wait_deadline(issue_number, now) else {
            return false;
        };
        // A wait exists only once its evidence matched, so its deadline is
        // always recorded with it. Unread evidence holds nothing.
        match observed.and_then(|seat| seat.candidate) {
            None => false,
            Some(candidate) => {
                tracing::info!(
                    issue_number,
                    window_id = %candidate.window_id,
                    session_id = %candidate.session_id,
                    %expires_at,
                    "Issues keeps a restarted seat waiting for its restore"
                );
                self.restore_waits.insert(
                    issue_number,
                    SchedulerRestoreWait {
                        candidate,
                        expires_at,
                        released: None,
                        restored_at: None,
                        admitted_at: None,
                        admitted_by: None,
                    },
                );
                true
            }
        }
    }

    /// Whether the current host's own restore of this seat passed its second
    /// match. One an earlier host left unfinished has to match again. Start
    /// times only have a resolution of seconds, so the host itself must match.
    fn restore_is_under_way(&self, wait: &SchedulerRestoreWait) -> bool {
        let host = self
            .window_snapshot_host
            .map(|(pid, started_at)| RestoreHost { pid, started_at });
        if host.is_none() || wait.admitted_by != host {
            return false;
        }
        wait.admitted_at
            .as_deref()
            .and_then(parse_rfc3339_utc)
            .zip(self.canvas_host_started_at())
            .is_some_and(|(admitted, started)| admitted >= started)
    }

    /// End the wait of the current launch; the ordinary deadlines apply again.
    pub(super) fn release_restore_wait(&mut self, issue_number: u64, reason: &str) {
        if self
            .restore_wait(issue_number)
            .is_none_or(|wait| wait.released.is_some())
        {
            return;
        }
        if let Some(wait) = self.restore_waits.get_mut(&issue_number) {
            tracing::info!(issue_number, reason, "Issues ended a restore wait");
            wait.released = Some(reason.to_string());
        }
    }

    /// End the wait once the current canvas shows the restored window. A
    /// starting window is still ahead of the second match, so it ends nothing.
    pub(super) fn release_restored_wait(&mut self, issue_number: u64, now: &str) {
        let row = self.runtime_consistency_at(issue_number, now);
        if row.consistency != Some(SchedulerRuntimeConsistency::Consistent)
            || row.pane_state == Some(WindowState::Starting)
            || self
                .restore_wait(issue_number)
                .is_none_or(|wait| wait.released.is_some())
        {
            return;
        }
        let observed_at = self
            .window_snapshot
            .as_ref()
            .map(|snapshot| snapshot.observed_at.clone());
        self.release_restore_wait(issue_number, "restored");
        if let Some(wait) = self.restore_waits.get_mut(&issue_number) {
            wait.restored_at = observed_at;
        }
    }

    /// Whether the saved evidence still admits the restore. `false` only
    /// for a seat whose own open wait no longer matches or has run out. A seat
    /// without a wait was never held; its row alone decides, as before.
    pub(crate) fn restore_wait_admits(&self, root: &Path, issue_number: u64, now: &str) -> bool {
        let Some(wait) = self
            .restore_wait(issue_number)
            .filter(|wait| wait.released.is_none())
        else {
            return true;
        };
        wait.is_open_at(now)
            && self.acknowledged_launch(issue_number).is_some_and(|ack| {
                let roster = self.agent_roster.as_ref();
                let restored = self.restored_session(issue_number);
                let recorded = Some(&wait.candidate);
                read_candidate(root, issue_number, ack, roster, recorded, restored).as_ref()
                    == recorded
            })
    }

    /// Only the waits of launches that are bound now are worth keeping.
    pub(super) fn persisted_restore_waits(&self) -> BTreeMap<u64, SchedulerRestoreWait> {
        self.restore_waits
            .iter()
            .filter(|(issue, _)| self.recorded_restore_wait(**issue).is_some())
            .map(|(issue, wait)| (*issue, wait.clone()))
            .collect()
    }

    /// Join another process's waits: a deadline and an ending, once written,
    /// survive a writer that has not seen them. A wait of a later host replaces
    /// the one that ended in a restore before that host started.
    pub(super) fn merge_restore_waits(&mut self, disk: &SchedulerPrefs) {
        for (&issue_number, incoming) in &disk.restore_waits {
            let local = self.recorded_restore_wait(issue_number).cloned();
            match local {
                Some(local)
                    if local.candidate.is_for_same_launch(&incoming.candidate)
                        && incoming.restored_before_host_of(&local.expires_at) => {}
                Some(local)
                    if local.candidate.is_for_same_launch(&incoming.candidate)
                        && local.restored_before_host_of(&incoming.expires_at) =>
                {
                    self.restore_waits.insert(issue_number, incoming.clone());
                }
                Some(local) if local.candidate.is_for_same_launch(&incoming.candidate) => {
                    let wait = self
                        .restore_waits
                        .get_mut(&issue_number)
                        .expect("current wait");
                    if parse_rfc3339_utc(&incoming.expires_at)
                        < parse_rfc3339_utc(&local.expires_at)
                    {
                        wait.expires_at.clone_from(&incoming.expires_at);
                    }
                    let admitted = |wait: &SchedulerRestoreWait| {
                        wait.admitted_at.as_deref().and_then(parse_rfc3339_utc)
                    };
                    if admitted(incoming) > admitted(&local) {
                        wait.admitted_at.clone_from(&incoming.admitted_at);
                        wait.admitted_by = incoming.admitted_by;
                    }
                    if wait.released.is_none() {
                        wait.released.clone_from(&incoming.released);
                        wait.restored_at.clone_from(&incoming.restored_at);
                    }
                }
                Some(_) => {}
                None => {
                    self.restore_waits.insert(issue_number, incoming.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::execution_state::{self, ExecutionOwnerKey, ExecutionOwnerKind};
    use crate::scheduler_worker::refresh_scheduler_execution_observations;

    const ISSUE: u64 = 8938;
    const CLAIM: &str = "claim-8938";
    const RAW_WINDOW: &str = "project-pane-old";
    const SESSION: &str = "restore-wait-holder";
    const HOST_TICKS: u64 = 100;

    fn plus(start: i64, offset_secs: i64) -> String {
        gwt_core::timestamp::UtcTimestamp::from_unix_seconds(start + offset_secs)
            .unwrap()
            .to_rfc3339()
    }

    /// The new host is this process: the project owner publishes the canvas
    /// and prepares the restores.
    struct Fixture {
        host: Option<crate::process::test_clock::ProcessClock>,
        host_pid: u32,
        _home: gwt_core::test_support::ScopedGwtHome,
        _temp: tempfile::TempDir,
        root: std::path::PathBuf,
        sessions: std::path::PathBuf,
        session: gwt_agent::Session,
        row: crate::PersistedWindowState,
        owner: ExecutionOwnerKey,
        monitor: SchedulerState,
        /// When the new host started. The restore reads the real clock, so this
        /// is the fixture's own creation; every judgement gets explicit times.
        start: i64,
    }

    impl Fixture {
        /// The run-68 shape: an unfinished autonomous seat whose old window
        /// was acknowledged long before the host that now publishes a canvas
        /// without it.
        fn new() -> Self {
            let start = gwt_core::timestamp::UtcTimestamp::now().timestamp();
            let at = |offset_secs| plus(start, offset_secs);
            let temp = tempfile::tempdir().unwrap();
            let home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
            let root = temp.path().join("repo");
            std::fs::create_dir_all(&root).unwrap();
            crate::cli::trusted_store::init_git_repo_with_origin(&root);
            let root = dunce::canonicalize(root).unwrap();
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let member = crate::agent_names::reserve_project_member(
                &root,
                &sessions,
                SESSION,
                Some(ISSUE),
                None,
                Some("delivery-8938"),
                None,
            )
            .unwrap();

            let owner = ExecutionOwnerKey {
                kind: ExecutionOwnerKind::Issue,
                number: ISSUE,
            };
            execution_state::materialize_at_launch(
                &root,
                owner.kind,
                owner.number,
                SESSION,
                "gwt-execute",
                false,
            )
            .unwrap();
            execution_state::ensure_generation_ledger(
                &root,
                owner,
                execution_state::LegacyActiveDisposition::Live,
            )
            .unwrap();
            let mut session = gwt_agent::Session::new(
                &root,
                format!("work/issue-{ISSUE}"),
                gwt_agent::AgentId::Codex,
            );
            session.id = SESSION.into();
            session.linked_issue_number = Some(ISSUE);
            session.launch_route = gwt_agent::LaunchRoute::Autonomous;
            session.project_state_root = Some(root.clone());
            session.agent_member_id = Some(member.agent_member_id.clone());
            session.agent_name = Some(member.name.clone());
            session.agent_session_id = Some("native-conversation".into());
            session.restore_window_on_startup = true;
            session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session.id.clone(),
                repo_hash: session.repo_hash.clone().unwrap(),
                owner_kind: "issue".into(),
                owner_number: ISSUE,
                identity: execution_state::current_execution_binding(&root, owner)
                    .unwrap()
                    .unwrap(),
                capability_generation: 1,
            });
            session.save(&sessions).unwrap();
            crate::agent_names::bind_project_member_session(
                &root,
                &member.agent_member_id,
                SESSION,
                SESSION,
            )
            .unwrap();
            let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
                .unwrap()
                .unwrap();
            // The previous host is gone, so nothing holds the worktree or
            // keeps its member busy.
            let dead_host = u32::MAX - 7;
            try_mutate_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&root), |prefs| {
                for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                    let assignment = member.assignment.as_mut().unwrap();
                    assignment.host_pid = dead_host;
                    assignment.host_started_at = Some(1);
                }
                Ok(())
            })
            .unwrap();
            gwt_agent::SessionRuntimeState::for_execution_process(
                gwt_agent::AgentStatus::Running,
                &identity,
                1,
                1,
                dead_host,
                1,
            )
            .save(&gwt_agent::runtime_state_path_for_pid(
                &sessions, dead_host, SESSION,
            ))
            .unwrap();

            let mut registry = crate::WindowRegistry::from_persisted(
                crate::load_workspace_state(&crate::workspace_state_path(&root)).unwrap(),
            );
            let mut row = registry.add_window(crate::WindowPreset::Codex);
            row.id = RAW_WINDOW.into();
            row.session_id = Some(SESSION.into());
            row.linked_issue_number = Some(ISSUE);
            row.status = WindowState::Stopped;

            let window = format!(
                "{}::{RAW_WINDOW}",
                gwt_core::paths::project_scope_hash(&root)
            );
            let mut prefs =
                load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&root)).unwrap();
            prefs.enabled = true;
            let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
            monitor.set_source_repository(Some(("example", "project")));
            monitor.set_autonomous_mode(true);
            monitor.terminal_queue_push(&[ISSUE], "test", &at(-1600));
            monitor.record_candidate(SchedulerIssue {
                author_login: None,
                number: ISSUE,
                title: "Issue 8938".into(),
                labels: Vec::new(),
                state: SchedulerIssueState::Open,
                body: None,
                url: None,
                readiness: SchedulerReadiness::NotApplicable,
                updated_at: Some("2026-12-22T00:00:00Z".into()),
            });
            assert!(monitor.complete_active_launch_with_claim(
                ISSUE,
                window,
                Some(CLAIM.into()),
                Some("delivery-8938".into()),
                Some(&at(-1567)),
            ));
            let fixture = Self {
                host: Some(Self::host_started_at(std::process::id(), start)),
                host_pid: std::process::id(),
                _home: home,
                _temp: temp,
                root,
                sessions,
                session,
                row,
                owner,
                monitor,
                start,
            };
            fixture.save_rows();
            fixture
        }

        fn at(&self, offset_secs: i64) -> String {
            plus(self.start, offset_secs)
        }

        fn restart_host(&self, offset_secs: i64) {
            self.host
                .as_ref()
                .unwrap()
                .set_btime((self.start + offset_secs) as u64 - HOST_TICKS / 100);
        }

        /// Another process publishes the canvas from now on.
        fn replace_host(&mut self, offset_secs: i64) {
            self.host_pid = std::process::id() + 1;
            // Dropping a clock restores the one before it, so drop it first.
            self.host = None;
            self.host = Some(Self::host_started_at(
                self.host_pid,
                self.start + offset_secs,
            ));
        }

        fn host_started_at(pid: u32, start: i64) -> crate::process::test_clock::ProcessClock {
            crate::process::test_clock::ProcessClock::new(
                pid,
                HOST_TICKS,
                start as u64 - HOST_TICKS / 100,
            )
        }

        /// The restored window as the new host's canvas shows it.
        fn pane(&self, status: WindowState) -> SchedulerWindowObservation {
            SchedulerWindowObservation {
                monitor_owned: true,
                window_id: self.window(),
                issue_number: Some(ISSUE),
                status,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: Some(SESSION.into()),
                task_agent: None,
            }
        }

        fn window(&self) -> String {
            self.monitor.launched_windows[&ISSUE].clone()
        }

        fn save_rows(&self) {
            crate::save_workspace_state(
                &crate::workspace_state_path(&self.root),
                &crate::PersistedWindowRegistry {
                    windows: vec![self.row.clone()],
                    next_z_index: 2,
                },
            )
            .unwrap();
        }

        /// One daemon pass: the new host's canvas, then the deadline check.
        fn tick(&mut self, offset_secs: i64) -> Vec<u64> {
            self.tick_with(offset_secs, Vec::new())
        }

        fn tick_with(
            &mut self,
            offset_secs: i64,
            windows: Vec<SchedulerWindowObservation>,
        ) -> Vec<u64> {
            let now = self.at(offset_secs);
            self.show_canvas(&now, windows);
            refresh_scheduler_execution_observations(&mut self.monitor, &self.root);
            self.monitor.expire_stale_unbound_launches(&now)
        }

        fn show_canvas(&mut self, now: &str, windows: Vec<SchedulerWindowObservation>) {
            self.monitor.record_window_snapshot_from_host(
                SchedulerWindowSnapshot {
                    project_tab_id: gwt_core::paths::project_scope_hash(&self.root).to_string(),
                    observed_at: now.into(),
                    windows,
                },
                self.host_pid,
                HOST_TICKS,
                BTreeSet::new(),
            );
        }

        /// Restoring another seat frees every dead reservation.
        fn free_reservation(&mut self, last_issue: u64) {
            for member in &mut self.monitor.agent_roster.as_mut().unwrap().members {
                member.assignment = None;
                member.last_issue_number = Some(last_issue);
            }
        }

        /// Whether the seat still waits once a pass has seen the evidence. An
        /// unproven process hold may keep the row itself; that is not a wait.
        fn waits_at(&mut self, offset_secs: i64) -> bool {
            self.tick(offset_secs);
            let now = self.at(offset_secs);
            self.monitor.missing_window_awaits_restore(ISSUE, &now)
        }

        fn take_over(&self, to_session_id: &str) {
            let takeover = execution_state::GenerationTakeoverRequest {
                operation_id: "restore-wait-takeover".into(),
                principal_id: "gwt-host-continuation".into(),
                work_id: None,
                source: None,
                from_session_id: SESSION.into(),
                to_session_id: to_session_id.into(),
                reason: "verified dead predecessor".into(),
                requested_at: gwt_core::timestamp::UtcTimestamp::now(),
            };
            execution_state::prepare_generation_takeover(&self.root, self.owner, &takeover)
                .unwrap();
            execution_state::activate_generation_takeover(&self.root, self.owner, &takeover)
                .unwrap();
        }

        /// The daemon takes over what the owner wrote meanwhile.
        fn adopt_disk(&mut self) {
            let disk =
                load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&self.root)).unwrap();
            self.monitor.rebase_daemon_driver_prefs(&disk);
        }

        fn save_monitor(&self) {
            save_scheduler_prefs(
                &scheduler_prefs_path_for_repo_path(&self.root),
                &self.monitor.prefs(),
            )
            .unwrap();
        }

        /// The owner's restore preparation, up to its refusal code.
        fn restore(&self) -> Option<String> {
            self.restore_into(false)
        }

        fn owner_restore(
            &self,
            worktree_reserved: bool,
        ) -> crate::project_runtime::installation::OwnerSavedSessionRestore {
            crate::project_runtime::installation::OwnerSavedSessionRestore {
                request: serde_json::Value::Null,
                source: gwt_agent::Session::load(&self.sessions.join(format!("{SESSION}.toml")))
                    .unwrap(),
                origin: gwt_agent::SessionLaunchOrigin::AutomaticRestore,
                account_switch: None,
                registry: std::sync::Arc::new(std::sync::Mutex::new(
                    crate::WindowRegistry::from_persisted(
                        crate::load_workspace_state(&crate::workspace_state_path(&self.root))
                            .unwrap(),
                    ),
                )),
                placeholders: vec![self.row.clone()],
                worktree_reserved,
                registry_after: None,
                launch_started: false,
                member_reservation: None,
                pm_prior_assignment: None,
                refusal: None,
            }
        }

        fn restore_into(&self, worktree_reserved: bool) -> Option<String> {
            let mut restore = self.owner_restore(worktree_reserved);
            let mut config =
                gwt_agent::AgentLaunchBuilder::new(self.session.agent_id.clone()).build();
            let result = crate::project_runtime::installation::prepare_owner_saved_session_restore(
                &self.root,
                &self.sessions,
                &mut restore,
                &mut config,
                &mut Default::default(),
                &std::sync::atomic::AtomicBool::new(true),
            );
            if let Err(detail) = &result {
                println!("restore stopped: {detail}");
                // The owner's own cleanup after a failed preparation.
                crate::project_runtime::installation::finish_owner_restore_failure(
                    &self.root,
                    &self.sessions,
                    &mut restore,
                    detail,
                )
                .unwrap();
            }
            let code = restore.refusal.map(|refusal| refusal.code);
            if code.is_none() {
                result.unwrap();
            }
            code
        }
    }

    /// Run-68: the expired old ACK used to requeue the seat 80 seconds after
    /// the new host started, so its restore at 233 seconds found no row.
    #[test]
    fn issue_8938_expired_ack_does_not_refuse_the_startup_restore() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty(), "the exact seat waits");
        // The seat stays reserved, but nothing about it reads as working.
        assert!(fixture.monitor.active_launches.contains(&ISSUE));
        assert!(!fixture.monitor.has_observed_monitor_runtime(ISSUE));
        assert_eq!(
            fixture
                .monitor
                .runtime_consistency_at(ISSUE, &fixture.at(80))
                .consistency,
            Some(SchedulerRuntimeConsistency::Missing)
        );
        fixture.save_monitor();
        assert_eq!(fixture.restore(), None);
    }

    /// A normal quit ends the seats and then the host, while gwtd keeps
    /// scanning. The canvas that host left behind says nothing about the seat,
    /// so the row stays for the host that restores it.
    #[test]
    fn the_last_canvas_of_an_ended_host_requeues_nothing() {
        for stopped_pane_shown in [true, false] {
            let mut fixture = Fixture::new();
            fixture.replace_host(-1500);
            let windows = stopped_pane_shown
                .then(|| fixture.pane(WindowState::Stopped))
                .into_iter()
                .collect::<Vec<_>>();
            let last_canvas = fixture.at(0);
            fixture.show_canvas(&last_canvas, windows);
            // The host process is gone from here on.
            fixture.host = None;
            for offset_secs in [5, 130, 310, 590, 1200] {
                let now = fixture.at(offset_secs);
                let settlements =
                    refresh_scheduler_execution_observations(&mut fixture.monitor, &fixture.root);
                let expired = fixture.monitor.expire_stale_unbound_launches(&now);
                let idle = fixture.monitor.reconcile_idle_windows(&settlements, &now);
                assert!(
                    expired.is_empty() && idle.requeued.is_empty() && idle.released.is_empty(),
                    "{offset_secs}s after the quit (pane shown: {stopped_pane_shown}): \
                     {expired:?} {idle:?}"
                );
                assert!(fixture.monitor.launched_windows.contains_key(&ISSUE));
            }

            // The next host finds the row and keeps it until its restore.
            fixture.host_pid = std::process::id();
            fixture.host = Some(Fixture::host_started_at(
                std::process::id(),
                fixture.start + 1300,
            ));
            assert!(fixture.waits_at(1380));
        }
    }

    /// Issue #8623: a conversation its account may not continue is refused the
    /// same way every time, so the PM must not wait for a retry of it.
    #[test]
    fn an_account_refusal_is_final_and_other_failures_are_retried() {
        let mut session = gwt_agent::Session::new("/repo", "", gwt_agent::AgentId::ClaudeCode);
        let missing = crate::account_switch::claude_conversation_resumable(&session).unwrap_err();
        session.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: "claude-default".into(),
            env_key: crate::account_homes::home_env_key("claude").unwrap().into(),
            credential_home: None,
            owner_identity: None,
        });
        let unconfirmed =
            crate::account_switch::claude_conversation_resumable(&session).unwrap_err();
        assert_ne!(missing, unconfirmed);
        for (detail, retryable) in [
            (missing, false),
            (unconfirmed, false),
            ("the agent could not be started", true),
        ] {
            let fixture = Fixture::new();
            let mut restore = fixture.owner_restore(false);
            assert_eq!(
                restore.outcome(detail)["restore_refusal"]["retryable"],
                retryable,
                "{detail}"
            );
            crate::project_runtime::installation::finish_owner_restore_failure(
                &fixture.root,
                &fixture.sessions,
                &mut restore,
                detail,
            )
            .unwrap();
            assert_eq!(restore.refusal.unwrap().retryable, retryable, "{detail}");
        }
    }

    /// AC-018 of SPEC core/agent-interruption-lifecycle.
    #[test]
    fn only_a_second_interruption_in_a_row_stops_the_automatic_restore() {
        for (count, refusal) in [(1, None), (2, Some("interrupted_repeatedly"))] {
            let mut fixture = Fixture::new();
            assert!(fixture.tick(80).is_empty());
            fixture.save_monitor();
            gwt_agent::update_session(&fixture.sessions, SESSION, |session| {
                session.consecutive_interruptions = count - 1;
                session.record_interruption();
                Ok(())
            })
            .unwrap();
            assert_eq!(fixture.restore().as_deref(), refusal);
        }
    }

    #[test]
    fn issue_8938_wait_ends_300_seconds_after_the_host_started() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        let wait = fixture.monitor.restore_waits[&ISSUE].clone();
        assert_eq!(wait.expires_at, fixture.at(300));
        assert!(fixture.tick(299).is_empty());
        assert_eq!(fixture.monitor.restore_waits[&ISSUE], wait);
        assert!(fixture
            .monitor
            .restore_wait_admits(&fixture.root, ISSUE, &fixture.at(299)));
        assert!(!fixture
            .monitor
            .restore_wait_admits(&fixture.root, ISSUE, &fixture.at(300)));
        assert_eq!(fixture.tick(300), vec![ISSUE]);
    }

    #[test]
    fn issue_8938_another_restart_does_not_extend_the_deadline() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        fixture.save_monitor();
        let prefs =
            load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
        assert_eq!(prefs.restore_waits, fixture.monitor.restore_waits);

        // The next host starts 200 seconds later and rebuilds from prefs.
        fixture.monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        fixture.restart_host(200);
        assert!(fixture.tick(299).is_empty());
        assert_eq!(
            fixture.monitor.restore_waits[&ISSUE].expires_at,
            fixture.at(300)
        );
        assert_eq!(fixture.tick(300), vec![ISSUE]);
        assert!(fixture.monitor.prefs().restore_waits.is_empty());
    }

    #[test]
    fn issue_8938_incomplete_or_foreign_evidence_does_not_wait() {
        type Change = fn(&mut Fixture);
        let changes: [(&str, Change); 8] = [
            ("no window row", |fixture| {
                fixture.row.id = "project-pane-other".into();
            }),
            ("row of another Session", |fixture| {
                fixture.row.session_id = Some("another-session".into());
            }),
            ("row without its Issue", |fixture| {
                fixture.row.linked_issue_number = None;
            }),
            ("closed window", |fixture| {
                fixture.session.restore_window_on_startup = false;
                fixture.session.save(&fixture.sessions).unwrap();
            }),
            ("no execution binding", |fixture| {
                fixture.session.execution_binding = None;
                fixture.session.save(&fixture.sessions).unwrap();
            }),
            ("Session without a member", |fixture| {
                fixture.session.agent_member_id = None;
                fixture.session.save(&fixture.sessions).unwrap();
            }),
            ("ACK without a claim", |fixture| {
                fixture.monitor.launched_claims.remove(&ISSUE);
                fixture
                    .monitor
                    .launch_confirmations
                    .get_mut(&ISSUE)
                    .unwrap()
                    .claim_id = None;
            }),
            ("no roster", |fixture| fixture.monitor.agent_roster = None),
        ];
        for (name, change) in changes {
            let mut fixture = Fixture::new();
            change(&mut fixture);
            fixture.save_rows();
            assert!(!fixture.waits_at(80), "{name}");
            assert!(fixture.monitor.restore_waits.is_empty(), "{name}");
        }
    }

    #[test]
    fn issue_8938_a_missing_session_does_not_wait() {
        let mut fixture = Fixture::new();
        std::fs::remove_file(fixture.sessions.join(format!("{SESSION}.toml"))).unwrap();
        assert!(!fixture.waits_at(80));
        assert!(fixture.monitor.restore_waits.is_empty());
    }

    /// A wait never exists without its match and its recorded deadline.
    #[test]
    fn issue_8938_unread_evidence_does_not_wait() {
        let mut fixture = Fixture::new();
        let now = fixture.at(80);
        fixture.show_canvas(&now, Vec::new());
        assert_eq!(
            fixture.monitor.expire_stale_unbound_launches(&now),
            vec![ISSUE]
        );
    }

    #[test]
    fn issue_8938_evidence_of_an_earlier_ack_does_not_wait() {
        let mut fixture = Fixture::new();
        let now = fixture.at(80);
        fixture.show_canvas(&now, Vec::new());
        refresh_scheduler_execution_observations(&mut fixture.monitor, &fixture.root);
        fixture
            .monitor
            .launch_confirmations
            .get_mut(&ISSUE)
            .unwrap()
            .confirmed_at = fixture.at(-1000);
        assert_eq!(
            fixture.monitor.expire_stale_unbound_launches(&now),
            vec![ISSUE]
        );
    }

    /// The member's last Issue alone never starts a wait.
    #[test]
    fn issue_8938_a_seat_without_its_reservation_does_not_start_waiting() {
        let mut fixture = Fixture::new();
        fixture.free_reservation(ISSUE);
        assert_eq!(fixture.tick(80), vec![ISSUE]);
    }

    #[test]
    fn issue_8938_a_matched_seat_outlives_its_freed_reservation() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        fixture.free_reservation(ISSUE);
        assert!(fixture.tick(90).is_empty());
        fixture.free_reservation(1);
        assert_eq!(fixture.tick(100), vec![ISSUE], "the member took other work");
    }

    #[test]
    fn issue_8938_a_settled_execution_does_not_wait() {
        let mut fixture = Fixture::new();
        execution_state::settle(
            &fixture.root,
            SESSION,
            execution_state::ExecutionSettlement::Blocked {
                reason: "operator decision".into(),
                missing_verification: None,
            },
        )
        .unwrap();
        assert_eq!(fixture.tick(80), vec![ISSUE]);
    }

    #[test]
    fn issue_8938_a_new_generation_ends_the_wait() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        fixture.take_over("successor");
        assert!(!fixture
            .monitor
            .restore_wait_admits(&fixture.root, ISSUE, &fixture.at(81)));
        assert!(!fixture.waits_at(90));
        assert!(fixture.monitor.restore_waits[&ISSUE].released.is_some());
    }

    /// The seat is matched again immediately before the restore, not only at
    /// the first absence judgement.
    #[test]
    fn issue_8938_a_seat_change_refuses_the_restore_and_ends_the_wait() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        fixture.save_monitor();
        // The member took another Issue meanwhile.
        try_mutate_scheduler_prefs(
            &scheduler_prefs_path_for_repo_path(&fixture.root),
            |prefs| {
                for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                    member.assignment.as_mut().unwrap().issue_number = Some(1);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(fixture.restore().as_deref(), Some("restore_wait_ended"));
        let disk =
            load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
        fixture.monitor.rebase_daemon_driver_prefs(&disk);
        assert_eq!(fixture.tick(90), vec![ISSUE]);
    }

    #[test]
    fn issue_8938_a_refused_restore_ends_the_wait() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        // Only a seat with an assignment shares its worktree (Issue #8949).
        fixture.save_monitor();
        try_mutate_scheduler_prefs(
            &scheduler_prefs_path_for_repo_path(&fixture.root),
            |prefs| {
                for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                    member.assignment = None;
                    member.last_issue_number = Some(ISSUE);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            fixture.restore_into(true).as_deref(),
            Some("worktree_already_restoring")
        );
        let disk =
            load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
        // The running daemon still holds the open wait; the ending wins.
        fixture.monitor.rebase_daemon_driver_prefs(&disk);
        assert_eq!(fixture.tick(90), vec![ISSUE]);
    }

    #[test]
    fn issue_8938_a_restored_window_ends_the_wait() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        let restored = fixture.pane(WindowState::Running);
        assert!(fixture.tick_with(100, vec![restored]).is_empty());
        assert!(fixture.monitor.restore_waits[&ISSUE].released.is_some());
        // Lost again: the ordinary acknowledged-window deadline applies.
        assert_eq!(fixture.tick(120), vec![ISSUE]);
    }

    /// An automatic restore keeps the window and its old ACK, so the next
    /// restart has to protect the same launch again.
    #[test]
    fn issue_8938_a_restored_seat_waits_again_after_the_next_restart() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        let restored = fixture.pane(WindowState::Running);
        assert!(fixture.tick_with(200, vec![restored]).is_empty());
        fixture.save_monitor();

        let prefs =
            load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
        let mut stale = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        fixture.monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        fixture.restart_host(1000);
        assert!(fixture.tick(1080).is_empty(), "the second restart waits");
        // The earlier restore, still on disk, does not end the new wait.
        let disk =
            load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
        fixture.monitor.rebase_daemon_driver_prefs(&disk);
        assert!(fixture.tick(1299).is_empty());
        // A writer that only knew the earlier restore adopts the new wait.
        stale.rebase_daemon_driver_prefs(&fixture.monitor.prefs());
        assert_eq!(stale.restore_waits, fixture.monitor.restore_waits);
        assert_eq!(stale.restore_waits[&ISSUE].released, None);
        assert_eq!(fixture.tick(1300), vec![ISSUE]);
    }

    /// The restore that passed the second match replaces its own reservation
    /// before its window shows. That is no change of the seat.
    #[test]
    fn issue_8938_a_restore_in_preparation_keeps_its_seat() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        fixture.save_monitor();
        assert_eq!(fixture.restore(), None);
        fixture.adopt_disk();
        assert!(
            fixture.tick(90).is_empty(),
            "the canvas is still the old one"
        );
        assert!(fixture.tick(299).is_empty());
        assert_eq!(fixture.tick(300), vec![ISSUE], "the deadline still holds");
    }

    /// The restore may even start before the first absence judgement.
    #[test]
    fn issue_8938_a_restore_ahead_of_the_first_judgement_keeps_its_seat() {
        let mut fixture = Fixture::new();
        fixture.save_monitor();
        assert_eq!(fixture.restore(), None);
        fixture.adopt_disk();
        assert!(fixture.tick(80).is_empty());
        assert!(fixture.tick(299).is_empty());
        assert_eq!(fixture.tick(300), vec![ISSUE]);
    }

    /// Passing the second match excuses only what the restore itself changes.
    #[test]
    fn issue_8938_a_seat_that_changes_hands_during_the_restore_is_not_kept() {
        let admitted = || {
            let mut fixture = Fixture::new();
            assert!(fixture.tick(80).is_empty());
            fixture.save_monitor();
            assert_eq!(fixture.restore(), None);
            fixture.adopt_disk();
            assert!(fixture.tick(90).is_empty());
            fixture
        };
        // The member took another Issue.
        let mut fixture = admitted();
        fixture.free_reservation(1);
        assert_eq!(fixture.tick(100), vec![ISSUE]);
        drop(fixture);

        // A new generation took over, from an active or a completed one.
        for completed in [false, true] {
            let mut fixture = admitted();
            let next = execution_state::SuccessorRequest {
                operation_id: "restore-wait-successor".into(),
                principal_id: "gwt-host-continuation".into(),
                work_id: None,
                source: "execution-continue".into(),
                session_binding_id: "restore-wait-successor-binding".into(),
                initial_session_id: SESSION.into(),
                entrypoint: "gwt-execute".into(),
                requested_at: gwt_core::timestamp::UtcTimestamp::now(),
            };
            let generation = |fixture: &Fixture| {
                execution_state::current_execution_binding(&fixture.root, fixture.owner)
                    .unwrap()
                    .unwrap()
                    .generation_id
            };
            let before = generation(&fixture);
            if completed {
                execution_state::settle(
                    &fixture.root,
                    SESSION,
                    execution_state::ExecutionSettlement::Completed,
                )
                .unwrap();
                execution_state::prepare_successor(&fixture.root, fixture.owner, &next)
            } else {
                execution_state::prepare_active_continuation_successor(
                    &fixture.root,
                    fixture.owner,
                    &next,
                )
            }
            .unwrap();
            execution_state::activate_successor(&fixture.root, fixture.owner, &next).unwrap();
            assert_ne!(generation(&fixture), before);
            let current = execution_state::load(&fixture.root).unwrap().unwrap();
            assert_eq!(
                current.status,
                execution_state::ExecutionControlStatus::Active
            );
            assert_eq!(fixture.tick(100), vec![ISSUE], "completed: {completed}");
        }

        // Another Session, not one of this member, took the generation over.
        let mut fixture = admitted();
        fixture.take_over("successor");
        assert!(!fixture.waits_at(100));
        assert_eq!(
            fixture.monitor.restore_waits[&ISSUE].released.as_deref(),
            Some("restore evidence changed")
        );
    }

    /// The deadline counts from the host that admitted the restore, also when
    /// the next host starts before any absence was judged.
    #[test]
    fn issue_8938_an_early_admission_keeps_the_first_hosts_deadline() {
        let mut fixture = Fixture::new();
        fixture.save_monitor();
        assert!(admit_issue_restore(&fixture.root, &fixture.monitor, ISSUE).unwrap());
        fixture.adopt_disk();
        assert_eq!(
            parse_rfc3339_utc(&fixture.monitor.restore_waits[&ISSUE].expires_at),
            parse_rfc3339_utc(&fixture.at(300))
        );
        fixture.restart_host(100);
        assert!(fixture.tick(110).is_empty());
        assert!(fixture.tick(299).is_empty());
        assert_eq!(fixture.tick(300), vec![ISSUE]);
    }

    /// A preparation the previous host left behind proves nothing any more,
    /// even when the next host started within the same second (Issue #8949).
    #[test]
    fn issue_8938_a_preparation_of_an_earlier_host_is_matched_again() {
        for same_second in [false, true] {
            let mut fixture = Fixture::new();
            assert!(fixture.tick(80).is_empty());
            fixture.save_monitor();
            assert_eq!(fixture.restore(), None);
            fixture.adopt_disk();
            let wait = fixture.monitor.restore_waits[&ISSUE].clone();
            assert_eq!(wait.expires_at, fixture.at(300));
            let admitted = parse_rfc3339_utc(wait.admitted_at.as_deref().unwrap()).unwrap();
            let started = if same_second {
                admitted.timestamp() - fixture.start
            } else {
                100
            };
            fixture.replace_host(started);
            assert_eq!(fixture.tick(110), vec![ISSUE], "same second: {same_second}");
            assert_eq!(
                fixture
                    .monitor
                    .canvas_host_started_at()
                    .unwrap()
                    .timestamp(),
                fixture.start + started
            );
        }
    }

    /// agent-interruption-lifecycle AC-013: gwt ends again before the launch
    /// names the window that the restore gave the Session. The next host knows
    /// the seat by the Session that was restored.
    #[test]
    fn a_restart_before_the_launch_names_the_restored_window_keeps_the_seat() {
        let restored = |shown: bool| {
            let mut fixture = Fixture::new();
            assert!(fixture.tick(10).is_empty());
            fixture.save_monitor();
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
            let mut prefs =
                load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
            let wait = prefs.restore_waits.get_mut(&ISSUE).unwrap();
            wait.admitted_at = Some(now);
            wait.admitted_by = RestoreHost::current();
            if shown {
                wait.released = Some("restored".into());
                wait.restored_at = Some(fixture.at(20));
            }
            fixture.monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
            fixture.save_monitor();
            fixture.row.id = "project-pane-restored".into();
            fixture.save_rows();
            fixture.replace_host(40);
            fixture
        };
        for shown in [false, true] {
            let mut fixture = restored(shown);
            assert!(fixture.tick(50).is_empty(), "shown: {shown}");
            fixture.save_monitor();
            assert_eq!(fixture.restore(), None, "shown: {shown}");

            // Another agent's window says nothing about the seat.
            let mut fixture = restored(shown);
            fixture.row.session_id = Some("another-session".into());
            fixture.save_rows();
            assert_eq!(fixture.tick(50), vec![ISSUE], "shown: {shown}");
        }
        // A seat that a host refused stays refused in its new window too.
        let mut fixture = restored(false);
        fixture
            .monitor
            .release_restore_wait(ISSUE, "restore refused: test");
        fixture.save_monitor();
        assert_eq!(fixture.restore().as_deref(), Some("no_monitor_row"));
    }

    /// A seat this host will not restore is not held, whether the refusal comes
    /// before its wait or after.
    #[test]
    fn issue_8938_a_seat_the_host_will_not_restore_does_not_wait() {
        let refused = [(SESSION.to_string(), "stale".to_string())];
        let mut early = Fixture::new();
        early.save_monitor();
        refuse_issue_restores(&early.root, &refused).unwrap();
        early.adopt_disk();
        assert_eq!(early.tick(80), vec![ISSUE]);
        drop(early);

        let mut late = Fixture::new();
        assert!(late.tick(80).is_empty());
        late.save_monitor();
        refuse_issue_restores(&late.root, &[("another".into(), "stale".into())]).unwrap();
        late.adopt_disk();
        assert!(late.tick(90).is_empty(), "another seat was refused");
        refuse_issue_restores(&late.root, &refused).unwrap();
        late.adopt_disk();
        assert_eq!(late.tick(100), vec![ISSUE]);
    }

    /// Issue #8949 AC-6: asking again for a seat this host already restored
    /// reaches the reservation check and leaves the running Session alone.
    #[test]
    fn issue_8949_a_restored_seat_survives_another_restore_request() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        fixture.save_monitor();
        assert_eq!(fixture.restore(), None);
        fixture.adopt_disk();
        let path = scheduler_prefs_path_for_repo_path(&fixture.root);
        let member = fixture.session.agent_member_id.clone().unwrap();
        let reservation = |fixture: &Fixture| {
            let roster = fixture.monitor.agent_roster.as_ref().unwrap();
            roster
                .members
                .iter()
                .find(|candidate| candidate.agent_member_id == member)
                .and_then(|member| member.assignment.clone())
                .unwrap()
        };
        let opening = reservation(&fixture).reservation_id;
        crate::agent_names::bind_project_member_session(&fixture.root, &member, &opening, SESSION)
            .unwrap();
        fixture.adopt_disk();
        gwt_agent::update_session(&fixture.sessions, SESSION, |session| {
            session.update_status(gwt_agent::AgentStatus::Running);
            Ok(())
        })
        .unwrap();
        let load = |fixture: &Fixture| {
            gwt_agent::Session::load(&fixture.sessions.join(format!("{SESSION}.toml"))).unwrap()
        };
        let running = load(&fixture);
        let bound = reservation(&fixture);

        // The canvas may or may not have shown the restored window already.
        for shown in [false, true] {
            if shown {
                let pane = fixture.pane(WindowState::Running);
                assert!(fixture.tick_with(100, vec![pane]).is_empty());
                assert!(fixture.monitor.restore_waits[&ISSUE].restored_at.is_some());
                fixture.save_monitor();
            }
            let released = fixture.monitor.restore_waits[&ISSUE].released.clone();
            assert_eq!(
                fixture.restore_into(true).as_deref(),
                Some("worktree_already_restoring"),
                "shown: {shown}"
            );
            let after = load(&fixture);
            assert_eq!(after.status, running.status, "shown: {shown}");
            assert!(after.restore_window_on_startup, "shown: {shown}");
            let disk = load_scheduler_prefs(&path).unwrap();
            assert_eq!(disk.restore_waits.len(), 1);
            let wait = &disk.restore_waits[&ISSUE];
            assert_eq!(wait.released, released, "shown: {shown}");
            assert_eq!(wait.restored_at.is_some(), shown);
            fixture.adopt_disk();
            assert_eq!(reservation(&fixture), bound);
        }
    }

    /// The restored process holds its seat, which skips every deadline. The
    /// restore still has to be recorded for the next restart to wait again.
    #[test]
    fn issue_8938_a_live_restored_process_records_its_restore() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        let starting = fixture.pane(WindowState::Starting);
        let running = fixture.pane(WindowState::Running);
        let mut held_tick = |offset_secs, windows| {
            let now = fixture.at(offset_secs);
            fixture.show_canvas(&now, windows);
            fixture
                .monitor
                .set_process_holds(BTreeSet::from([ISSUE]), BTreeSet::new());
            assert!(fixture
                .monitor
                .expire_stale_unbound_launches(&now)
                .is_empty());
            fixture.monitor.restore_waits[&ISSUE].released.clone()
        };
        // Neither a process nor a starting window alone is a restore.
        assert_eq!(held_tick(90, Vec::new()), None);
        assert_eq!(held_tick(100, vec![starting]), None);
        assert!(held_tick(200, vec![running]).is_some());
        fixture.save_monitor();

        let prefs =
            load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&fixture.root)).unwrap();
        fixture.monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        fixture.restart_host(1000);
        assert!(fixture.tick(1080).is_empty(), "the second restart waits");
        assert_eq!(fixture.tick(1300), vec![ISSUE]);
    }

    /// gwt ends right after a usage limit stopped the agent, before it looked at
    /// the task again. The waiting seat is restored, and nobody else starts it.
    #[test]
    fn a_seat_that_a_limit_just_stopped_is_restored() {
        for at_limit in [true, false] {
            let mut fixture = Fixture::new();
            fixture.monitor.claim_identities.insert(
                ISSUE,
                SchedulerClaimIdentity {
                    issue_number: ISSUE,
                    claim_id: CLAIM.into(),
                    owner: "host/session".into(),
                },
            );
            fixture.row.at_limit = at_limit;
            fixture.save_rows();
            assert_eq!(
                fixture.monitor.try_hold_provider_usage_limit(
                    ISSUE,
                    &fixture.window(),
                    "Codex",
                    "usage limit reached",
                    Some(&fixture.at(-10)),
                    None,
                    &fixture.at(-1000),
                ),
                SchedulerProviderUsageLimitOutcome::Held
            );
            fixture.save_monitor();
            // The next gwt looks at its canvas before it restores the window.
            let look = |fixture: &mut Fixture, offset_secs| {
                let now = fixture.at(offset_secs);
                fixture.show_canvas(&now, Vec::new());
                crate::scheduler_worker::reconcile_verified_live_launch_bindings(
                    &mut fixture.monitor,
                    &fixture.root,
                    &now,
                );
                fixture.monitor.launch_bindings.len()
            };
            assert_eq!(look(&mut fixture, 2), 1);
            fixture.save_monitor();
            let refused = (!at_limit).then_some("no_monitor_row");
            assert_eq!(fixture.restore().as_deref(), refused);
            if at_limit {
                // The first look comes after the restore, and starts nothing.
                fixture.adopt_disk();
                assert!(fixture.tick(3).is_empty());
                fixture.monitor.set_gui_connected(true);
                let started = fixture.monitor.try_prepare_claim_effects_with_probe(
                    "host/session",
                    &fixture.at(4),
                    1,
                    |_| Ok::<_, std::convert::Infallible>(false),
                );
                assert_eq!(started, Ok(0));
            } else {
                assert_eq!(look(&mut fixture, RESTORE_WAIT_SECS + 1), 0);
            }
        }
    }

    /// The seat that a limit just took its task from, waiting in its window.
    fn limited_seat() -> Fixture {
        let mut fixture = Fixture::new();
        fixture.monitor.claim_identities.insert(
            ISSUE,
            SchedulerClaimIdentity {
                issue_number: ISSUE,
                claim_id: CLAIM.into(),
                owner: "host/session".into(),
            },
        );
        fixture.row.at_limit = true;
        fixture.save_rows();
        assert_eq!(
            fixture.monitor.try_hold_provider_usage_limit(
                ISSUE,
                &fixture.window(),
                "Codex",
                "usage limit reached",
                Some(&fixture.at(5000)),
                None,
                &fixture.at(-1000),
            ),
            SchedulerProviderUsageLimitOutcome::Held
        );
        fixture
    }

    /// Only the agent that the limit took the task from gets it back.
    #[test]
    fn a_task_that_went_on_without_its_limited_seat_is_not_given_back() {
        for case in [
            "the hold ended",
            "the claim was given up",
            "another start is on its way",
        ] {
            let mut fixture = limited_seat();
            let monitor = &mut fixture.monitor;
            match case {
                "the hold ended" => assert!(monitor.clear_retry_hold(ISSUE)),
                "the claim was given up" => monitor.release_confirmed_claim_for_issue(ISSUE),
                _ => {
                    monitor.active_launches.push(ISSUE);
                    let now = plus(fixture.start, -5);
                    monitor.launching_claimed_at.insert(ISSUE, now);
                }
            }
            fixture.save_monitor();
            assert_eq!(
                fixture.restore().as_deref(),
                Some("no_monitor_row"),
                "{case}"
            );
        }
    }

    /// The window shows as starting before the restore is matched again.
    #[test]
    fn issue_8938_a_starting_window_does_not_skip_the_second_match() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        let starting = fixture.pane(WindowState::Starting);
        assert!(fixture.tick_with(100, vec![starting]).is_empty());
        fixture.free_reservation(1);
        assert!(!fixture
            .monitor
            .restore_wait_admits(&fixture.root, ISSUE, &fixture.at(101)));
    }

    #[test]
    fn issue_8938_a_launch_of_this_host_keeps_the_ordinary_deadline() {
        let mut fixture = Fixture::new();
        let confirmed_at = fixture.at(5);
        fixture
            .monitor
            .launch_confirmations
            .get_mut(&ISSUE)
            .unwrap()
            .confirmed_at = confirmed_at;
        assert!(fixture.tick(124).is_empty());
        assert_eq!(fixture.tick(125), vec![ISSUE]);
        assert!(fixture.monitor.restore_waits.is_empty());
    }

    #[test]
    fn issue_8938_the_idle_classifier_keeps_a_waiting_seat() {
        let mut fixture = Fixture::new();
        assert!(fixture.tick(80).is_empty());
        for offset in [90, 299] {
            assert!(fixture.tick(offset).is_empty());
            let now = fixture.at(offset);
            let settlements =
                refresh_scheduler_execution_observations(&mut fixture.monitor, &fixture.root);
            let outcome = fixture.monitor.reconcile_idle_windows(&settlements, &now);
            assert!(outcome.released.is_empty(), "{offset}");
            assert!(fixture.monitor.active_launches.contains(&ISSUE));
        }
    }
}
