//! Chooses which agent seats run in a seat host process (Issue #9051).

use std::path::PathBuf;

use gwt_terminal::seat_host::{SeatHostLaunch, SUPPORTED};

/// Hidden role of the `gwtd` binary, see [`gwt_terminal::seat_host`].
pub use gwt_terminal::seat_host::SEAT_HOST_ARG;

/// No owner can take a seat over yet. Its host therefore ends the agent soon
/// after the owner is gone, as closing a local PTY would, instead of leaving
/// it running where nothing can reach it.
const ORPHAN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// The host for a new agent seat, or `None` while `[project_owner].seat_host`
/// is off.
pub(crate) fn launch_for_agent(session_id: &str) -> Option<SeatHostLaunch> {
    if !SUPPORTED {
        return None;
    }
    let settings = gwt_config::Settings::load().unwrap_or_default();
    launch_with(settings.project_owner.seat_host, session_id)
}

fn launch_with(enabled: bool, session_id: &str) -> Option<SeatHostLaunch> {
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
    Some(SeatHostLaunch {
        program,
        args: vec![SEAT_HOST_ARG.to_string()],
        dir,
        seat_id,
        labels: [("session_id".to_string(), session_id.to_string())].into(),
        orphan_grace: Some(ORPHAN_GRACE),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seat_host_is_used_only_when_chosen() {
        assert!(launch_with(false, "session").is_none());
        let first = launch_with(true, "session").expect("chosen");
        let second = launch_with(true, "session").expect("chosen");
        assert_eq!(first.labels["session_id"], "session");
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
            "a seat nobody can take over must not outlive its owner for long"
        );
    }
}
