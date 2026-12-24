//! Issue #8528: telling the Monitor of a project that an Issue was closed or
//! reopened on GitHub. The operations and the Issues screen share it.

use std::{io, path::Path};

use gwt_github::{IssueSnapshot, IssueState};

/// Deliver the revision to the live daemon before its ACK. Only a definitely
/// unsent control may fall back to the fenced, locked prefs writer. A project
/// without a Monitor store has nothing to tell.
pub fn notify_monitor_of_issue_state(
    project_root: &Path,
    snapshot: &IssueSnapshot,
) -> io::Result<()> {
    let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project_root);
    if !prefs_path.exists() {
        return Ok(());
    }
    let payload = crate::runtime_daemon_events::issue_monitor_payload(
        "control",
        serde_json::json!({ "issue_state": {
            "number": snapshot.number.0,
            "state": match snapshot.state {
                IssueState::Closed => "closed",
                IssueState::Open => "open",
            },
            "updated_at": snapshot.updated_at.0,
        }}),
        std::process::id(),
    );
    // GitHub has already committed this revision. Allow scope resolution and
    // durable acknowledgment beyond the GUI's 200ms hot-path budget.
    match crate::daemon_publisher::publish_issue_monitor_control_with_timeout(
        project_root,
        payload,
        std::time::Duration::from_secs(5),
    ) {
        Ok(()) => return Ok(()),
        Err(error) if error.allows_local_fallback() => {}
        Err(error) => return Err(io::Error::other(error.to_string())),
    }
    crate::try_mutate_issue_monitor_prefs_without_authority_fence(&prefs_path, |prefs| {
        let mut monitor = crate::IssueMonitorState::with_prefs(
            crate::IssueMonitorConfig::default(),
            prefs.clone(),
        );
        match snapshot.state {
            IssueState::Closed => {
                monitor.record_closed(snapshot.number.0, Some(snapshot.updated_at.0.clone()))
            }
            IssueState::Open => {
                monitor.record_reopened(snapshot.number.0, Some(snapshot.updated_at.0.clone()));
            }
        }
        *prefs = monitor.prefs();
        Ok(())
    })
    .map(|_| ())
}
