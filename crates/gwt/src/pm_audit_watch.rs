//! Looks once an hour whether a check of a project's Project Manager is due,
//! one project after the other (SPEC pm/pm-evaluation-and-audit FR-026 to
//! FR-033, NF-001).

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use gwt::pm_audit::Outcome;
use gwt::BackendEvent;
use gwt_core::repo_hash::ProjectKey;
use tokio::time::{interval_at, Instant, MissedTickBehavior};

use crate::embedded_server::ClientHub;
use crate::OutboundEvent;

const LOOK_EVERY: Duration = Duration::from_secs(60 * 60);
/// A computer that just started gwt has enough to do.
const FIRST_LOOK: Duration = Duration::from_secs(15 * 60);

pub async fn run(clients: ClientHub, project_roots: Arc<RwLock<Vec<PathBuf>>>) {
    let mut ticker = interval_at(Instant::now() + FIRST_LOOK, LOOK_EVERY);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let roots = project_roots
            .read()
            .map(|roots| roots.clone())
            .unwrap_or_default();
        for root in roots {
            let clients = clients.clone();
            let looked = tokio::task::spawn_blocking(move || look(&clients, &root)).await;
            if let Err(error) = looked {
                tracing::warn!(%error, "a look at the Project Manager ended early");
            }
        }
    }
}

fn look(clients: &ClientHub, root: &Path) {
    // Read each time, so that turning it off holds for the next project.
    if !gwt::pm_audit::is_on() {
        return;
    }
    match gwt::pm_audit::run_when_due(root) {
        Ok(Some(Outcome::Audited(audit))) => {
            tracing::info!(
                tool = %audit.tool,
                records = audit.records,
                left = audit.left,
                findings = audit.findings.len(),
                dropped = audit.dropped,
                input_tokens = audit.input_tokens,
                output_tokens = audit.output_tokens,
                "a check of the Project Manager ended"
            );
            clients.dispatch(told(root, &audit).into_iter().collect());
        }
        Ok(Some(outcome)) => tracing::debug!(?outcome, "no check of the Project Manager now"),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "a check of the Project Manager failed"),
    }
}

/// One notice for one check, and none without something important.
pub fn told(root: &Path, audit: &gwt_core::pm_audit::Audit) -> Option<OutboundEvent> {
    let message = gwt::pm_audit::notice(audit)?;
    let key = gwt_core::project_execution_policy::project_key(root);
    Some(OutboundEvent::project(
        ProjectKey::parse(&key).ok()?,
        BackendEvent::SchedulerToast {
            host_notice: false,
            notification_transition: None,
            notification_transition_id: None,
            level: "info".into(),
            message,
            issue_number: None,
        },
    ))
}
