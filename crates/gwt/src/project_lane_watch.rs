//! Asks the lanes of the open projects while a window is open, and records what
//! changed and how it differs from the answer of the project's gwtd (Issue
//! #9051, SPEC core/terminal-gwtd). Off unless
//! `[project_owner].project_lanes` is set. Nothing uses the answers yet.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use gwt::project_lanes::{ProjectSight, Sight};
use gwt::project_task_list::TaskList;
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
    let mut compared = BTreeMap::new();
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
                compared.retain(|root, _| projects.iter().any(|one| one.project_root == *root));
                for project in &projects {
                    compare(&mut compared, project).await;
                }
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

/// How the tasks from the records differ from what the project's gwtd says.
async fn compare(compared: &mut BTreeMap<PathBuf, (String, u8)>, project: &ProjectSight) {
    let Sight::Read(tasks) = &project.sight else {
        return;
    };
    let root = project.project_root.clone();
    let gwtd = match tokio::task::spawn_blocking(move || TaskList::from_gwtd(&root)).await {
        Ok(Ok(Some(gwtd))) => gwtd,
        // Without its gwtd there is nothing to compare with.
        Ok(Ok(None)) | Err(_) => return,
        Ok(Err(error)) => {
            tracing::debug!(%error, "the gwtd of the project did not answer");
            return;
        }
    };
    let report = tasks.compared_with_gwtd(&gwtd);
    if settled(compared, &project.project_root, report.to_string()) {
        tracing::info!(
            target: "gwt.project_lanes",
            project = %project.project_root.display(),
            agrees = report.agrees(),
            %report,
            "a project's tasks from the records were compared with its gwtd"
        );
    }
}

/// Whether this result came twice in a row, for the first time. The two sides
/// are asked one after the other, so a change in between shows up once.
fn settled(compared: &mut BTreeMap<PathBuf, (String, u8)>, root: &Path, report: String) -> bool {
    let (last, times) = compared.entry(root.into()).or_default();
    if *last != report {
        (*last, *times) = (report, 0);
    }
    *times = times.saturating_add(1);
    *times == 2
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
    fn a_comparison_is_recorded_once_it_comes_again() {
        let mut compared = BTreeMap::new();
        let mut settled = |report: &str| settled(&mut compared, Path::new("a"), report.into());
        assert!(!settled("passing"));
        assert_eq!(["same"; 3].map(&mut settled), [false, true, false]);
        assert!(!settled("other"));
    }

    #[test]
    fn only_a_changed_answer_is_recorded() {
        let sight = |name: &str, waiting: &[u64]| ProjectSight {
            project_root: name.into(),
            sight: Sight::Read(TaskList {
                enabled: true,
                waiting: waiting.into(),
                ..Default::default()
            }),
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
