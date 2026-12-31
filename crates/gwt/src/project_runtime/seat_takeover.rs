//! Takes over the seats that outlived this project's previous owner
//! (Issue #9051, SPEC core/seat-host).
//!
//! A seat host keeps an agent running while no owner is connected. The owner
//! leaves a note with the host once an agent is fully launched, and its
//! successor turns that note back into the same runtime. A seat without a
//! usable note is ended: its conversation is then restored like after any
//! other lost owner, instead of running where nothing can reach it.

use super::{launch_payload::ActiveAgentSession, monitor::MonitorLaunch};
use crate::{agent_capability::AgentCapabilityIssuer, WindowProcessStatus};
use gwt_terminal::Pane;
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{atomic::AtomicBool, Arc},
};

/// Bumped when a note can no longer be read by a newer owner.
const NOTE_VERSION: u32 = 1;

/// Everything a successor cannot read from durable state. It holds the agent's
/// bearer, so it stays in the memory of the seat host and is never logged.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SeatNote {
    version: u32,
    pub incarnation: u64,
    pub started_at_ms: u64,
    pub child_started_at: u64,
    /// The process that started the agent. Its runtime namespace is part of
    /// the agent's environment.
    pub launched_by: u32,
    pub active: ActiveAgentSession,
    pub capability_token: String,
    /// The bearer held producing authority, not only observation.
    pub executing: bool,
    pub purpose_title: Option<String>,
    pub member_reservation: Option<String>,
    pub hook_status: Option<WindowProcessStatus>,
    /// The seat worked on an Issue for the scheduler.
    pub scheduled: bool,
}

impl SeatNote {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        incarnation: u64,
        started_at_ms: u64,
        child_started_at: u64,
        launched_by: u32,
        active: ActiveAgentSession,
        capability_token: String,
        executing: bool,
        purpose_title: Option<String>,
        member_reservation: Option<String>,
        hook_status: Option<WindowProcessStatus>,
        scheduled: bool,
    ) -> Self {
        Self {
            version: NOTE_VERSION,
            incarnation,
            started_at_ms,
            child_started_at,
            launched_by,
            active,
            capability_token,
            executing,
            purpose_title,
            member_reservation,
            hook_status,
            scheduled,
        }
    }

    #[cfg(unix)]
    fn parse(note: Option<&str>) -> Result<Self, String> {
        let note = note.ok_or("its launch had not finished")?;
        // The parse error is not repeated: it could quote the bearer.
        let note: Self = serde_json::from_str(note).map_err(|_| "its note is unreadable")?;
        if note.version != NOTE_VERSION {
            return Err(format!("its note has version {}", note.version));
        }
        Ok(note)
    }
}

/// A running agent that this owner now drives.
pub(crate) struct TakenOverSeat {
    pub note: SeatNote,
    pub pane: Pane,
    pub current: Arc<AtomicBool>,
    pub session: gwt_agent::Session,
    pub monitor: Option<MonitorLaunch>,
}

/// The ports that running agents still report to.
#[derive(Default)]
pub(crate) struct AgentPortsInUse {
    pub own: Option<u16>,
    /// Between two owners of another project nobody holds its port, so one
    /// that starts meanwhile has to leave it alone.
    pub other_projects: std::collections::HashSet<u16>,
}

#[cfg(unix)]
pub(crate) fn agent_ports_in_use(project_key: &str) -> AgentPortsInUse {
    use crate::seat_host::{all_seats, AGENT_PORT_LABEL, PROJECT_LABEL};
    let port = |record: &gwt_terminal::seat_host::SeatRecord| {
        record.labels.get(AGENT_PORT_LABEL)?.parse::<u16>().ok()
    };
    let (own, other): (Vec<_>, Vec<_>) = all_seats().into_iter().partition(|(_, record)| {
        record.labels.get(PROJECT_LABEL).map(String::as_str) == Some(project_key)
    });
    AgentPortsInUse {
        // One owner started every seat of a project on the same port, unless a
        // successor could not get it. Prefer the port of the newest seat.
        own: own
            .iter()
            .max_by_key(|(_, record)| record.started_at_ms)
            .and_then(|(_, record)| port(record)),
        other_projects: other
            .iter()
            .filter_map(|(_, record)| port(record))
            .collect(),
    }
}

#[cfg(not(unix))]
pub(crate) fn agent_ports_in_use(_project_key: &str) -> AgentPortsInUse {
    AgentPortsInUse::default()
}

#[cfg(not(unix))]
pub(crate) fn take_over(
    _root: &Path,
    _project_key: &str,
    _issuer: &AgentCapabilityIssuer,
    _host_instance_id: &str,
    _registry: Option<&crate::persistence::PersistedWindowRegistry>,
) -> Vec<TakenOverSeat> {
    Vec::new()
}

/// Take over every running seat of this project. Call before anything treats
/// the previous owner's Sessions as ended, and only while holding the
/// project's owner lease.
#[cfg(unix)]
pub(crate) fn take_over(
    root: &Path,
    project_key: &str,
    issuer: &AgentCapabilityIssuer,
    host_instance_id: &str,
    registry: Option<&crate::persistence::PersistedWindowRegistry>,
) -> Vec<TakenOverSeat> {
    use gwt_terminal::seat_host::{end_unusable_seat, forget_lost_seat, SeatHostConnection};

    let mut taken = Vec::new();
    for (dir, record) in crate::seat_host::seats_of_project(project_key) {
        let connection = match SeatHostConnection::attach(&dir) {
            Ok(connection) => connection,
            Err(error) => {
                if !forget_lost_seat(&dir, &record) {
                    let ended = end_unusable_seat(&dir, &record);
                    tracing::error!(target: "gwt.owner.recovery", seat_id = %record.seat_id, %error, ?ended,
                        "ending a running seat that does not answer");
                }
                continue;
            }
        };
        match prepare(
            root,
            project_key,
            issuer,
            host_instance_id,
            registry,
            &connection,
        ) {
            Ok(prepared) => {
                let window_id = prepared.note.active.window_id.clone();
                match Pane::over_seat_host(window_id.clone(), connection) {
                    Ok(pane) => {
                        tracing::info!(target: "gwt.owner.recovery", seat_id = %record.seat_id,
                            session_id = %prepared.session.id, window_id = %window_id,
                            "took over a running seat");
                        taken.push(TakenOverSeat {
                            note: prepared.note,
                            pane,
                            current: prepared.current,
                            session: prepared.session,
                            monitor: prepared.monitor,
                        });
                    }
                    Err(error) => {
                        issuer.revoke_token(&prepared.note.capability_token);
                        tracing::error!(target: "gwt.owner.recovery", seat_id = %record.seat_id, %error,
                            "a running seat could not be driven");
                    }
                }
            }
            Err(reason) => {
                tracing::warn!(target: "gwt.owner.recovery", seat_id = %record.seat_id, %reason,
                    "ending a seat that cannot be taken over");
                if let Err(error) = connection.end() {
                    tracing::error!(target: "gwt.owner.recovery", seat_id = %record.seat_id, %error,
                        "a seat did not accept its end");
                }
            }
        }
    }
    taken
}

#[cfg(unix)]
struct Prepared {
    note: SeatNote,
    current: Arc<AtomicBool>,
    session: gwt_agent::Session,
    monitor: Option<MonitorLaunch>,
}

/// Move the durable identity of one seat to this process.
#[cfg(unix)]
fn prepare(
    root: &Path,
    project_key: &str,
    issuer: &AgentCapabilityIssuer,
    host_instance_id: &str,
    registry: Option<&crate::persistence::PersistedWindowRegistry>,
    connection: &gwt_terminal::seat_host::SeatHostConnection,
) -> Result<Prepared, String> {
    let note = SeatNote::parse(connection.note())?;
    let labels = &connection.record().labels;
    let port = labels.get(crate::seat_host::AGENT_PORT_LABEL);
    if port != issuer.agent_port().map(|port| port.to_string()).as_ref() {
        return Err("it reports to a port that is no longer available".into());
    }
    let id = &note.active.window_id;
    let raw = id
        .strip_prefix(&format!("{project_key}::"))
        .ok_or("its window belongs to another project")?;
    let row = registry
        .ok_or("the window registry is unavailable")?
        .windows
        .iter()
        .find(|row| row.id == raw)
        .filter(|row| row.session_id.as_deref() == Some(note.active.session_id.as_str()))
        .ok_or("its window was closed")?;
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let session =
        gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", note.active.session_id)))
            .map_err(|error| format!("its Session is unavailable: {error}"))?;
    let host_started_at = crate::process::host_process_start_time(std::process::id())
        .ok_or("this owner's start time is unavailable")?;
    // Read before the move, which changes where it points.
    let started_at =
        gwt_agent::runtime_state_path_for_pid(&sessions_dir, note.launched_by, &session.id);
    let left_at =
        gwt_agent::runtime_takeover::moved_runtime_state_path(&started_at).unwrap_or(started_at);
    gwt_agent::runtime_takeover::take_over_runtime_state(
        &sessions_dir,
        &session.id,
        note.launched_by,
        gwt_agent::runtime_takeover::TakenOverChild {
            pid: connection.record().child_pid,
            started_at: note.child_started_at,
            incarnation: note.incarnation,
        },
        std::process::id(),
        host_started_at,
    )
    .map_err(|error| format!("its runtime state cannot be moved: {error}"))?;
    let kept_at = gwt_agent::runtime_state_path(&sessions_dir, &session.id);
    if let Err(error) = crate::daemon_runtime::move_untold_state(&left_at, &kept_at) {
        tracing::warn!(target: "gwt.owner.recovery", session_id = %session.id, %error,
            "what nobody heard of a running agent could not be taken along");
    }
    issuer.readmit(
        root,
        &session.id,
        note.executing
            .then(|| session.execution_binding.clone())
            .flatten(),
        note.capability_token.clone(),
    )?;
    // The agent runs either way. Without its assignment it only looks free.
    let member = if crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path) {
        crate::agent_registry::take_over_pm_seat(root, &session.id)
            .map_err(|error| error.to_string())
    } else {
        crate::agent_names::take_over_seat(root, &session.id)
    };
    if let Err(error) = member {
        tracing::error!(target: "gwt.owner.recovery", session_id = %session.id, %error,
            "a running agent kept its former assignment");
    }
    let current = Arc::new(AtomicBool::new(true));
    let monitor = super::monitor::capture_restored_launch(
        root,
        id,
        note.incarnation,
        host_instance_id,
        current.clone(),
        &session,
        Some(row),
    )
    .unwrap_or_else(|error| {
        tracing::error!(target: "gwt.owner.recovery", session_id = %session.id, %error,
            "the Issue of a running agent could not be read");
        None
    });
    if note.scheduled && monitor.is_none() {
        tracing::warn!(target: "gwt.owner.recovery", session_id = %session.id,
            "a running agent no longer holds its Issue");
    }
    Ok(Prepared {
        note,
        current,
        session,
        monitor,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_note_of_this_version_is_used() {
        assert!(SeatNote::parse(None).is_err());
        let error = SeatNote::parse(Some(r#"{"version":1,"capability_token":"secret"#))
            .err()
            .unwrap();
        assert!(!error.contains("secret"), "{error}");
    }
}
