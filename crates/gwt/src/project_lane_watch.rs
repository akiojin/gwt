//! Asks the lanes of the open projects while a window is open, and records what
//! changed (Issue #9051, SPEC core/terminal-gwtd). Off unless
//! `[project_owner].project_lanes` is set. Nothing uses the answers yet.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use gwt::project_lanes::{ProjectSight, Sight};
use gwt::terminal_gwtd::Client;
use tokio::time::{interval, MissedTickBehavior};

use crate::embedded_server::ClientHub;

const LOOK_EVERY: Duration = Duration::from_secs(60);

pub async fn run(clients: ClientHub, project_roots: Arc<RwLock<Vec<PathBuf>>>) {
    // Its own connection, so that the usage never waits for a project.
    let mut lanes = match Client::of_this_gwt() {
        Ok(lanes) => lanes,
        Err(error) => {
            tracing::warn!(%error, "the lanes of the projects are not available");
            return;
        }
    };
    let mut seen = BTreeMap::new();
    let mut ticker = interval(LOOK_EVERY);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if !clients.browser_session_state().1 {
            continue;
        }
        let roots = project_roots
            .read()
            .map(|roots| roots.clone())
            .unwrap_or_default();
        match lanes.projects(roots).await {
            Ok(projects) => {
                for project in changed(&mut seen, projects) {
                    tracing::info!(
                        target: "gwt.project_lanes",
                        project = %project.project_root.display(),
                        sight = ?project.sight,
                        "a project's lane answered"
                    );
                }
            }
            Err(error) => tracing::warn!(%error, "the lanes of the projects did not answer"),
        }
    }
}

/// The projects whose answer differs from the one before.
fn changed(seen: &mut BTreeMap<PathBuf, Sight>, projects: Vec<ProjectSight>) -> Vec<ProjectSight> {
    let before = std::mem::take(seen);
    projects
        .into_iter()
        .filter(|project| {
            seen.insert(project.project_root.clone(), project.sight.clone());
            before.get(&project.project_root) != Some(&project.sight)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_changed_answer_is_recorded() {
        let sight = |name: &str, waiting: &[u64]| ProjectSight {
            project_root: name.into(),
            sight: Sight::Read {
                enabled: true,
                waiting: waiting.into(),
            },
        };
        let mut seen = BTreeMap::new();
        let first = vec![sight("a", &[1]), sight("b", &[])];
        assert_eq!(changed(&mut seen, first.clone()), first);
        assert!(changed(&mut seen, first).is_empty());
        let next = vec![sight("a", &[1]), sight("b", &[2])];
        assert_eq!(changed(&mut seen, next), [sight("b", &[2])]);
        // A project that was closed and opened again is recorded again.
        changed(&mut seen, vec![sight("b", &[2])]);
        assert_eq!(changed(&mut seen, vec![sight("a", &[1])]).len(), 1);
    }
}
