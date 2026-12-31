//! Chooses which agent seats run in a seat host process (Issue #9051).

use std::{collections::BTreeMap, path::PathBuf};

use gwt_terminal::seat_host::{SeatHostLaunch, SeatRecord, SUPPORTED};

/// Hidden role of the `gwtd` binary, see [`gwt_terminal::seat_host`].
pub use gwt_terminal::seat_host::SEAT_HOST_ARG;

/// How long a seat waits for an owner. A restarted gwtd takes its seats over
/// within seconds, but a crash of the whole application lasts until somebody
/// starts it again. Time in which the machine sleeps does not count.
const ORPHAN_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

pub(crate) const PROJECT_LABEL: &str = "project_key";
/// The port on which the agent reaches its gwtd. It is fixed in the agent's
/// environment, so a successor has to listen there too.
pub(crate) const AGENT_PORT_LABEL: &str = "agent_port";

/// The host for a new agent seat, or `None` while `[project_owner].seat_host`
/// is off.
pub(crate) fn launch_for_agent(
    session_id: &str,
    project_key: &str,
    agent_port: Option<u16>,
) -> Option<SeatHostLaunch> {
    if !SUPPORTED {
        return None;
    }
    let settings = gwt_config::Settings::load().unwrap_or_default();
    launch_with(
        settings.project_owner.seat_host,
        session_id,
        project_key,
        agent_port,
    )
}

fn launch_with(
    enabled: bool,
    session_id: &str,
    project_key: &str,
    agent_port: Option<u16>,
) -> Option<SeatHostLaunch> {
    if !enabled {
        return None;
    }
    let program = match std::env::current_exe() {
        Ok(current) => crate::cli::gwtd_resolver::gwtd_companion_path(&current),
        Err(error) => {
            tracing::error!(%error, "seat host program is unknown; the daemon owns this PTY");
            return None;
        }
    };
    let seat_id = uuid::Uuid::new_v4().simple().to_string();
    let dir: PathBuf = gwt_core::paths::gwt_seats_dir().join(&seat_id);
    let mut labels = BTreeMap::from([
        ("session_id".to_string(), session_id.to_string()),
        (PROJECT_LABEL.to_string(), project_key.to_string()),
    ]);
    if let Some(port) = agent_port {
        labels.insert(AGENT_PORT_LABEL.to_string(), port.to_string());
    }
    Some(SeatHostLaunch {
        program,
        args: vec![SEAT_HOST_ARG.to_string()],
        dir,
        seat_id,
        labels,
        orphan_grace: Some(ORPHAN_GRACE),
    })
}

/// The recorded seats of every project of this user, running or lost.
pub(crate) fn all_seats() -> Vec<(PathBuf, SeatRecord)> {
    gwt_terminal::seat_host::recorded_seats(&gwt_core::paths::gwt_seats_dir())
}

/// The recorded seats of one project, running or lost.
pub(crate) fn seats_of_project(project_key: &str) -> Vec<(PathBuf, SeatRecord)> {
    all_seats()
        .into_iter()
        .filter(|(_, record)| {
            record.labels.get(PROJECT_LABEL).map(String::as_str) == Some(project_key)
        })
        .collect()
}

/// The Sessions whose agents run in a seat host of this user.
pub fn hosted_sessions() -> std::collections::HashSet<String> {
    gwt_terminal::seat_host::recorded_seats(&gwt_core::paths::gwt_seats_dir())
        .into_iter()
        .filter_map(|(_, mut record)| record.labels.remove("session_id"))
        .collect()
}

/// Whether this very agent sits in a seat host, and so lives on between two
/// owners.
pub(crate) fn holds_agent(session_id: &str, child_pid: u32) -> bool {
    all_seats().iter().any(|(_, record)| {
        record.child_pid == child_pid
            && record.labels.get("session_id").map(String::as_str) == Some(session_id)
    })
}

/// Whether agents of this project may outlive their owner right now.
pub fn project_has_seats(project_key: &str) -> bool {
    !seats_of_project(project_key).is_empty()
}

#[derive(Debug, Default)]
pub(crate) struct StopReport {
    pub stopped: usize,
    pub failures: Vec<String>,
}

/// End every seat of this user. A live owner notices it like any other exit.
#[cfg(unix)]
pub(crate) fn stop_all() -> StopReport {
    let mut report = StopReport::default();
    for (dir, record) in gwt_terminal::seat_host::recorded_seats(&gwt_core::paths::gwt_seats_dir())
    {
        use gwt_terminal::seat_host::{end_unusable_seat, forget_lost_seat, SeatHostConnection};
        let ended = SeatHostConnection::attach(&dir)
            .map_err(|error| error.to_string())
            .and_then(|seat| seat.end().map_err(|error| error.to_string()));
        match ended {
            Ok(()) => report.stopped += 1,
            Err(_) if forget_lost_seat(&dir, &record) => {}
            Err(error) => match end_unusable_seat(&dir, &record) {
                Ok(()) => report.stopped += 1,
                Err(_) => report
                    .failures
                    .push(format!("process {}: {error}", record.host_pid)),
            },
        }
    }
    report
}

#[cfg(not(unix))]
pub(crate) fn stop_all() -> StopReport {
    StopReport::default()
}

/// The port in an agent-facing URL such as `http://127.0.0.1:4100/hook`.
pub(crate) fn url_port(url: &str) -> Option<u16> {
    url.split_once("://")?
        .1
        .split(['/', '?'])
        .next()?
        .rsplit_once(':')?
        .1
        .parse()
        .ok()
}

/// Point this command at the runtime state of its agent if another process
/// took the agent over since it was started. Call before starting threads.
pub fn follow_moved_runtime_state() {
    let Some(path) = std::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV) else {
        return;
    };
    if let Some(moved) =
        gwt_agent::runtime_takeover::moved_runtime_state_path(std::path::Path::new(&path))
    {
        std::env::set_var(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, moved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seat_host_is_used_only_when_chosen() {
        assert!(launch_with(false, "session", "project", None).is_none());
        let first = launch_with(true, "session", "project", Some(4100)).expect("chosen");
        let second = launch_with(true, "session", "project", None).expect("chosen");
        assert_eq!(first.labels["session_id"], "session");
        assert_eq!(first.labels[PROJECT_LABEL], "project");
        assert_eq!(first.labels[AGENT_PORT_LABEL], "4100");
        assert!(first.dir.starts_with(gwt_core::paths::gwt_seats_dir()));
        assert_ne!(
            first.dir, second.dir,
            "a resumed Session must not meet the seat it replaces"
        );
        assert!(first
            .program
            .file_stem()
            .is_some_and(|name| name.to_string_lossy().starts_with("gwtd")));
        assert!(
            first.orphan_grace.is_some(),
            "a seat whose owner never returns must end"
        );
    }

    #[test]
    fn the_agent_port_is_read_from_its_url() {
        assert_eq!(url_port("http://127.0.0.1:4100/internal/hook"), Some(4100));
        assert_eq!(url_port("http://host.docker.internal:80"), Some(80));
        assert_eq!(url_port("http://127.0.0.1/hook"), None);
        assert_eq!(url_port("not a url"), None);
    }
}
