//! Serialize machine-wide Monitor admission through durable child publication.

use std::{fs, path::Path, time::Duration};

use gwt_core::operation_deadline::{NamedFileLock, ScopedOperationDeadline};

use crate::{
    issue_monitor::IssueMonitorMaxActiveMode,
    session_inventory::{
        MachineSessionInventory, MachineSessionRole, SessionObservationUncertainty,
    },
};

pub(crate) const AUTO_CAPACITY_HOLD_PREFIX: &str = "Machine Agent Auto capacity hold:";

pub fn is_auto_capacity_hold(detail: &str) -> bool {
    detail.starts_with(AUTO_CAPACITY_HOLD_PREFIX)
}

const MANUAL_LIMIT_HOLD_PREFIX: &str = "Machine agent Manual limit reached:";
const MANUAL_UNVERIFIED_HOLD_PREFIX: &str =
    "Machine agent Manual admission cannot verify live workers";

/// A Manual refusal waits for a slot; it is not a failed launch attempt
/// (Issue #8551 decision (c): admission is the Monitor's only machine limit).
pub fn is_manual_capacity_hold(detail: &str) -> bool {
    detail.starts_with(MANUAL_LIMIT_HOLD_PREFIX)
        || detail.starts_with(MANUAL_UNVERIFIED_HOLD_PREFIX)
}

const SHOWN_UNCERTAINTIES: usize = 3;

/// The reason with the record it is about, which is what a person has to look
/// at when waiting does not help.
fn uncertainty_label(uncertainty: &SessionObservationUncertainty) -> String {
    let parts: Vec<_> = uncertainty.runtime_path.iter().collect();
    let record: std::path::PathBuf = parts[parts.len().saturating_sub(3)..].iter().collect();
    format!("{}: {}", uncertainty.reason, record.display())
}

#[derive(Clone, Copy)]
pub(crate) enum AdmissionScope {
    Monitor { unattended: bool },
    AutomaticReviewRestore,
}

/// Call from a blocking worker. The callback must publish the child's durable
/// runtime identity before returning success; no reservation survives this call.
pub(crate) fn with_admission<T>(
    sessions_dir: &Path,
    scope: AdmissionScope,
    spawn: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    with_inventory(
        scope,
        || crate::session_inventory::observe_machine_sessions(sessions_dir),
        spawn,
    )
}

fn with_inventory<T>(
    scope: AdmissionScope,
    observe: impl FnOnce() -> MachineSessionInventory,
    spawn: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _deadline = ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + Duration::from_secs(120),
    );
    let path = gwt_core::paths::gwt_home().join("machine-state/agent-admission.lock");
    gwt_config::home::assert_test_path(&path);
    fs::create_dir_all(path.parent().expect("machine admission parent"))
        .map_err(|error| format!("Machine agent admission lock is unavailable: {error}"))?;
    let _guard = NamedFileLock::acquire(&path, "machine agent admission")
        .map_err(|error| format!("Machine agent admission is busy or unavailable: {error}; retry after the current launch completes"))?;
    // A prepared GUI launch may have observed an older preference. Read the
    // authoritative setting only after obtaining the machine-wide spawn fence.
    let policy = crate::machine_agent_settings::ensure_migrated()
        .map_err(|error| format!("Machine agent admission cannot read its policy: {error}; repair machine agent settings before retrying"))?;
    let manual = policy.mode == IssueMonitorMaxActiveMode::Manual;
    let limit = match (scope, manual) {
        (AdmissionScope::AutomaticReviewRestore, true)
        | (AdmissionScope::Monitor { unattended: false }, false) => None,
        (AdmissionScope::Monitor { .. }, true) => Some(
            policy
                .manual_limit
                .ok_or("Machine agent Manual limit is unavailable")?,
        ),
        (_, false) => crate::agent_capacity::fresh_machine_budget(),
    };
    let Some(limit) = limit else {
        // The Monitor's accepted limit still applies when its Auto sample is
        // incomplete or has expired (Issue #5399).
        return spawn();
    };

    let inventory = observe();
    if !inventory.uncertainties.is_empty() {
        let reasons = inventory
            .uncertainties
            .iter()
            .map(uncertainty_label)
            .collect::<std::collections::BTreeSet<_>>();
        let more = reasons.len().saturating_sub(SHOWN_UNCERTAINTIES);
        let mut reasons = reasons
            .into_iter()
            .take(SHOWN_UNCERTAINTIES)
            .collect::<Vec<_>>()
            .join(", ");
        if more > 0 {
            reasons.push_str(&format!(", and {more} more"));
        }
        let message = if manual {
            format!("{MANUAL_UNVERIFIED_HOLD_PREFIX} ({reasons}). Wait for a fresh live observation or switch to Auto.")
        } else {
            format!("{AUTO_CAPACITY_HOLD_PREFIX} cannot verify live processes ({reasons}). Wait for a fresh live observation.")
        };
        return Err(message);
    }
    let live = inventory
        .sessions
        .iter()
        .filter(|session| !manual || session.role != MachineSessionRole::Pm)
        .count();
    if live >= limit {
        let message = if manual {
            format!("{MANUAL_LIMIT_HOLD_PREFIX} {live}/{limit} live non-PM workers across projects. Wait for a worker to finish, raise the Manual limit, or switch to Auto.")
        } else {
            format!("{AUTO_CAPACITY_HOLD_PREFIX} {live}/{limit} live processes across projects. Wait for a process to exit.")
        };
        return Err(message);
    }

    spawn()
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        path::PathBuf,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Barrier,
        },
    };

    use gwt_core::{operation_deadline::NamedFileLock, test_support::ScopedGwtHome};

    use super::*;
    use crate::{
        issue_monitor::IssueMonitorMaxActiveChangeSource,
        session_inventory::{
            MachineSessionObservation, MachineSessionRole, SessionObservation,
            SessionObservationUncertainty,
        },
    };

    fn worker(project: &str, role: MachineSessionRole) -> MachineSessionObservation {
        MachineSessionObservation {
            session: SessionObservation {
                session_id: project.into(),
                issue_number: None,
                execution_binding_missing: false,
                agent_id: "unknown".into(),
                worktree_path: PathBuf::from(project),
                worktree_exists: true,
                host_pid: 1,
                child_pid: 2,
                child_started_at: 3,
                started_at: String::new(),
                launch_origin: Default::default(),
                launch_entrypoint: None,
                restore_source_session_id: None,
            },
            project_root: PathBuf::from(project),
            repo_hash: None,
            role,
            monitor_owned: false,
            resident_memory_bytes: Some(1),
        }
    }

    fn manual(limit: usize) {
        crate::machine_agent_settings::set(
            Some(limit),
            IssueMonitorMaxActiveChangeSource::Gui,
            "now",
        )
        .unwrap();
    }

    fn assert_admission_locked() {
        let path = gwt_core::paths::gwt_home().join("machine-state/agent-admission.lock");
        assert_eq!(
            NamedFileLock::try_acquire(&path, "probe")
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock,
            "admission must retain the shared OS lock through observation and spawn"
        );
    }

    #[test]
    fn auto_counts_live_processes_after_the_measured_snapshot() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let capacity_path = gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json");
        fs::create_dir_all(capacity_path.parent().unwrap()).unwrap();
        fs::write(
            capacity_path,
            serde_json::json!({
                "observed_at": now,
                "expires_at": now + 30,
                "machine_budget": 3
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(crate::agent_capacity::fresh_machine_budget(), Some(3));

        let mut implementation = worker("project-a", MachineSessionRole::Implementation);
        implementation.session.issue_number = Some(3200);
        let mut review = worker("project-a-review", MachineSessionRole::Review);
        review.project_root = implementation.project_root.clone();
        review.session.issue_number = implementation.session.issue_number;
        review.session.child_pid = 3;
        let mut other_project = worker("project-b", MachineSessionRole::Implementation);
        other_project.session.child_pid = 4;
        let sessions = [implementation, review, other_project];
        let observe = |count| MachineSessionInventory {
            sessions: sessions[..count].to_vec(),
            ..Default::default()
        };

        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor { unattended: false },
                || observe(3),
                || Ok("attended spawn")
            ),
            Ok("attended spawn")
        );
        let refusal = with_inventory(
            AdmissionScope::Monitor { unattended: true },
            || observe(3),
            || Ok("unexpected spawn"),
        )
        .unwrap_err();
        assert!(refusal.contains("3/3"), "{refusal}");
        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor { unattended: true },
                || observe(2),
                || {
                    assert_admission_locked();
                    Ok("replacement admitted")
                }
            ),
            Ok("replacement admitted")
        );
    }

    #[test]
    fn projects_compete_for_the_final_manual_slot_under_the_shared_file_lock() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        manual(1);
        let workers = AtomicUsize::new(0);
        let start = Arc::new(Barrier::new(3));
        let results = std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for project in ["project-a", "project-b"] {
                let start = Arc::clone(&start);
                let home = home.path();
                let workers = &workers;
                threads.push(scope.spawn(move || {
                    let _home = ScopedGwtHome::set(home);
                    start.wait();
                    with_inventory(
                        AdmissionScope::Monitor { unattended: true },
                        || {
                            assert_admission_locked();
                            MachineSessionInventory {
                                sessions: (0..workers.load(Ordering::SeqCst))
                                    .map(|_| {
                                        worker("other-project", MachineSessionRole::Implementation)
                                    })
                                    .collect(),
                                ..Default::default()
                            }
                        },
                        || {
                            assert_admission_locked();
                            workers.fetch_add(1, Ordering::SeqCst);
                            Ok(project)
                        },
                    )
                }));
            }
            start.wait();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(workers.load(Ordering::SeqCst), 1);
        let refusal = results.into_iter().find_map(Result::err).unwrap();
        assert!(refusal.contains("1/1"), "{refusal}");
    }

    #[test]
    fn manual_counts_all_non_pm_workers_and_failed_spawn_releases_the_slot() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let inventory = || MachineSessionInventory {
            sessions: vec![
                worker("pm", MachineSessionRole::Pm),
                worker("review", MachineSessionRole::Review),
                worker("unknown", MachineSessionRole::Implementation),
            ],
            ..Default::default()
        };
        manual(3);
        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor { unattended: true },
                inventory,
                || {
                    assert_admission_locked();
                    Err::<(), _>("spawn failed".into())
                }
            ),
            Err("spawn failed".into())
        );
        drop(
            NamedFileLock::try_acquire(
                &gwt_core::paths::gwt_home().join("machine-state/agent-admission.lock"),
                "failed spawn recovery",
            )
            .expect("a failed callback releases the shared lock"),
        );
        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor { unattended: true },
                inventory,
                || Ok("recovered")
            )
            .unwrap(),
            "recovered"
        );
        manual(2);
        let refusal = with_inventory(
            AdmissionScope::Monitor { unattended: true },
            inventory,
            || -> Result<(), String> { panic!("full cap must refuse before spawn") },
        )
        .unwrap_err();
        assert!(refusal.contains("2/2"), "{refusal}");
    }

    #[test]
    fn issue_6822_stopped_dead_host_with_unreadable_recycled_child_allows_manual_launch() {
        use std::collections::BTreeMap;

        use gwt_agent::{AgentId, AgentStatus, Session, SessionRuntimeState};

        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        manual(1);
        let sessions = home.path().join("sessions");
        let session = Session::new(home.path(), "issue-6822", AgentId::Codex);
        session.save(&sessions).unwrap();
        let path = gwt_agent::runtime_state_path_for_pid(&sessions, 100, &session.id);
        let mut runtime = SessionRuntimeState::new(AgentStatus::Stopped);
        runtime.host_started_at = Some(10);
        runtime.child_pid = Some(201);
        for child_started_at in [Some(20), None] {
            runtime.child_started_at = child_started_at;
            runtime.save(&path).unwrap();
            let observed = crate::session_inventory::observe_with_processes(
                home.path(),
                &sessions,
                &BTreeMap::from([(201, 0)]),
                |_| false,
            );
            assert!(observed.sessions.is_empty());
            let result = with_inventory(
                AdmissionScope::Monitor { unattended: true },
                || MachineSessionInventory {
                    uncertainties: observed.uncertainties,
                    ..Default::default()
                },
                || {
                    assert_admission_locked();
                    Ok("launched")
                },
            );
            assert_eq!(result, Ok("launched"));
        }
        assert!(path.exists(), "observation must not delete the runtime");
    }

    #[test]
    fn uncertain_manual_observation_refuses_but_auto_preserves_existing_admission() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        manual(4);
        let record: PathBuf = ["runtime", "7", "unknown.json"].iter().collect();
        let refusal = with_inventory(
            AdmissionScope::Monitor { unattended: true },
            || MachineSessionInventory {
                uncertainties: vec![SessionObservationUncertainty {
                    runtime_path: Path::new("sessions").join(&record),
                    session_id: None,
                    reason: "child_identity_missing".into(),
                }],
                ..Default::default()
            },
            || -> Result<(), String> { panic!("unknown liveness must refuse before spawn") },
        )
        .unwrap_err();
        assert!(
            refusal.contains(&format!("child_identity_missing: {}", record.display()))
                && refusal.contains("Auto"),
            "{refusal}"
        );
        crate::machine_agent_settings::set(None, IssueMonitorMaxActiveChangeSource::Gui, "now")
            .unwrap();
        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor { unattended: true },
                || panic!("Auto keeps measured admission upstream"),
                || Ok("allowed")
            )
            .unwrap(),
            "allowed"
        );
    }

    #[test]
    fn manual_admits_with_childless_sessions_on_a_live_host_but_counts_live_workers() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = home.path().join("sessions");
        let pid = std::process::id();
        let started = crate::process::host_process_start_time(pid).unwrap();
        let mut session =
            gwt_agent::Session::new(home.path(), "childless", gwt_agent::AgentId::Codex);
        session.project_state_root = Some(home.path().to_path_buf());
        session.save(&sessions).unwrap();
        let path = gwt_agent::runtime_state_path_for_pid(&sessions, pid, &session.id);
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Stopped);
        runtime.host_started_at = Some(started);
        runtime.save(&path).unwrap();

        assert!(
            !crate::session_inventory::observe_session(&session, &sessions)
                .uncertainties
                .is_empty(),
            "a live preparation Host must still fence Session recovery"
        );
        manual(8);
        assert_eq!(
            with_admission(
                &sessions,
                AdmissionScope::Monitor { unattended: true },
                || Ok("launched")
            )
            .unwrap(),
            "launched"
        );

        runtime.child_pid = Some(pid);
        runtime.child_started_at = Some(started);
        runtime.save(&path).unwrap();
        manual(1);
        let refusal = with_admission(
            &sessions,
            AdmissionScope::Monitor { unattended: true },
            || -> Result<(), String> { panic!("the live worker already occupies the Manual slot") },
        )
        .unwrap_err();
        assert!(refusal.contains("1/1"), "{refusal}");
    }
}
