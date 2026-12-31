//! Serialize machine-wide Monitor admission through durable child publication.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Duration,
};

use gwt_core::operation_deadline::{NamedFileLock, ScopedOperationDeadline};

use crate::{
    scheduler::SchedulerMaxActiveMode,
    session_inventory::{
        MachineSessionInventory, MachineSessionRole, SessionObservationUncertainty,
    },
};

pub(crate) const AUTO_CAPACITY_HOLD_PREFIX: &str = "Machine Agent Auto capacity hold:";

pub fn is_auto_capacity_hold(detail: &str) -> bool {
    detail.starts_with(AUTO_CAPACITY_HOLD_PREFIX)
}

const LIMIT_HOLD_PREFIX: &str = "Limit of work at once reached:";
/// What an earlier version said, kept with the Issues it held.
const MANUAL_LIMIT_HOLD_PREFIX: &str = "Machine agent Manual limit reached:";
const MANUAL_UNVERIFIED_HOLD_PREFIX: &str =
    "Machine agent Manual admission cannot verify live workers";

/// A refusal over the number of this computer waits for a slot; it is not a
/// failed launch attempt (Issue #8551 decision (c): admission is the Monitor's
/// only machine limit).
pub fn is_manual_capacity_hold(detail: &str) -> bool {
    detail.starts_with(LIMIT_HOLD_PREFIX)
        || detail.starts_with(MANUAL_LIMIT_HOLD_PREFIX)
        || detail.starts_with(MANUAL_UNVERIFIED_HOLD_PREFIX)
}

/// Both refusals: nothing was started, and a later try can be.
pub fn is_capacity_hold(detail: &str) -> bool {
    is_auto_capacity_hold(detail) || is_manual_capacity_hold(detail)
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
pub(crate) enum AdmissionScope<'a> {
    Monitor {
        unattended: bool,
        /// The project of a check of work whose maker waits for it in a place
        /// of its own.
        review: Option<&'a Path>,
    },
    AutomaticReviewRestore,
}

/// Call from a blocking worker. The callback must publish the child's durable
/// runtime identity before returning success; no reservation survives this call.
pub(crate) fn with_admission<T>(
    sessions_dir: &Path,
    scope: AdmissionScope<'_>,
    spawn: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    with_inventory(
        scope,
        || crate::session_inventory::observe_machine_sessions(sessions_dir),
        spawn,
    )
}

fn with_inventory<T>(
    scope: AdmissionScope<'_>,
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
    let manual = policy.mode == SchedulerMaxActiveMode::Manual;
    if manual && policy.manual_limit.is_none() {
        return Err("Machine agent Manual limit is unavailable".into());
    }
    // The number of this computer counts every project's work and no PM. The
    // measured budget counts every process, and only holds back what gwt
    // starts by itself.
    let workers = matches!(scope, AdmissionScope::Monitor { .. })
        .then(|| policy.manual_limit.or(policy.worker_count))
        .flatten();
    let budget = (!manual
        && !matches!(
            scope,
            AdmissionScope::Monitor {
                unattended: false,
                ..
            }
        ))
    .then(crate::agent_capacity::fresh_machine_budget)
    .flatten();
    if workers.is_none() && budget.is_none() {
        // The Monitor's accepted limit still applies when its Auto sample is
        // incomplete or has expired (Issue #5399).
        return spawn();
    }

    let inventory = observe();
    // With the number alone, what is known to run is counted: a record that
    // stays unreadable must not stop everything else.
    if !inventory.uncertainties.is_empty() && (manual || budget.is_some()) {
        let reasons = inventory
            .uncertainties
            .iter()
            .map(uncertainty_label)
            .collect::<BTreeSet<_>>();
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
    let live = |counted: fn(MachineSessionRole) -> bool| {
        (inventory.sessions.iter())
            .filter(|session| counted(session.role))
            .count()
    };
    let is_review = match scope {
        AdmissionScope::Monitor { review, .. } => review.is_some(),
        AdmissionScope::AutomaticReviewRestore => true,
    };
    if let Some(limit) = workers {
        let working = live(|role| role != MachineSessionRole::Pm);
        // The makers can hold every place while they wait for a review, so one
        // review starts above the number (work-slots FR-014).
        // When the rest of the computer holds every place, only while nothing
        // that runs would make room by itself.
        let above = |project: &Path| {
            live(|role| role == MachineSessionRole::Review) == 0
                && (crate::agent_capacity::workers_outside(&inventory.sessions, project) < limit
                    || (inventory.uncertainties.is_empty()
                        && crate::agent_capacity::has_room_beside(live(|_| true))
                        && every_maker_waits_for_review(&inventory)))
        };
        let project = match scope {
            AdmissionScope::Monitor { review, .. } => review,
            AdmissionScope::AutomaticReviewRestore => None,
        };
        if working >= limit && !project.is_some_and(above) {
            return Err(format!("{LIMIT_HOLD_PREFIX} {working}/{limit} live workers across projects. The Issue starts when one finishes, or when the limit is raised in Settings."));
        }
    }
    if let Some(limit) = budget {
        let running = live(|_| true);
        if running >= limit
            && !(limit > 0
                && is_review
                && live(|role| role == MachineSessionRole::Review) == 0
                && crate::agent_capacity::has_room_beside(running)
                && every_maker_waits_for_review(&inventory))
        {
            return Err(format!("{AUTO_CAPACITY_HOLD_PREFIX} {running}/{limit} live processes across projects. Wait for a process to exit."));
        }
    }

    spawn()
}

/// Whether nothing that runs would make room by itself: every session that
/// does a task waits for its review. One that a person started by hand, or
/// whose task is not known, counts as working. So does a second one on the same
/// task: a task has one maker, so it is something else, such as a review that
/// nothing marks as one. Read only when a review is about to be refused.
fn every_maker_waits_for_review(inventory: &MachineSessionInventory) -> bool {
    let mut waiting = BTreeMap::new();
    let mut makers = BTreeSet::new();
    inventory
        .sessions
        .iter()
        .filter(|session| session.role != MachineSessionRole::Pm)
        .all(|session| {
            let issues = waiting
                .entry(session.project_root.as_path())
                .or_insert_with(|| issues_waiting_for_review(&session.project_root));
            session.monitor_owned
                && (session.session.issue_number).is_some_and(|issue| {
                    issues.contains(&issue)
                        && makers.insert((session.project_root.as_path(), issue))
                })
        })
}

fn issues_waiting_for_review(project_root: &Path) -> BTreeSet<u64> {
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    match crate::load_scheduler_prefs(&path) {
        Ok(prefs) => prefs
            .autonomous_records
            .iter()
            .filter(|record| record.waits_for_review())
            .map(|record| record.issue_number)
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "A review waits: the tasks of a project cannot be read");
            BTreeSet::new()
        }
    }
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
        scheduler::SchedulerMaxActiveChangeSource,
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
        crate::machine_agent_settings::set(Some(limit), SchedulerMaxActiveChangeSource::Gui, "now")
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
                AdmissionScope::Monitor {
                    unattended: false,
                    review: None,
                },
                || observe(3),
                || Ok("attended spawn")
            ),
            Ok("attended spawn")
        );
        let refusal = with_inventory(
            AdmissionScope::Monitor {
                unattended: true,
                review: None,
            },
            || observe(3),
            || Ok("unexpected spawn"),
        )
        .unwrap_err();
        assert!(refusal.contains("3/3"), "{refusal}");
        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor {
                    unattended: true,
                    review: None,
                },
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
                        AdmissionScope::Monitor {
                            unattended: true,
                            review: None,
                        },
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

    /// work-slots AC-003: the number holds across projects, also while a busy
    /// computer may lower it, and no Project Manager counts.
    #[test]
    fn the_number_of_this_computer_holds_across_projects() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        crate::machine_agent_settings::set_workers(Some(3), Some(true), "now").unwrap();
        let start = |running: &[(&str, MachineSessionRole)], unattended| {
            with_inventory(
                AdmissionScope::Monitor {
                    unattended,
                    review: None,
                },
                || MachineSessionInventory {
                    sessions: running
                        .iter()
                        .map(|(project, role)| worker(project, *role))
                        .collect(),
                    ..Default::default()
                },
                || Ok("started"),
            )
        };
        use MachineSessionRole::{Implementation, Pm, Review};
        let two = [
            ("a", Implementation),
            ("b", Implementation),
            ("a", Pm),
            ("b", Pm),
        ];
        let three = [("a", Implementation), ("b", Implementation), ("a", Review)];
        for unattended in [true, false] {
            assert_eq!(start(&two, unattended), Ok("started"));
            let refusal = start(&three, unattended).unwrap_err();
            assert!(is_manual_capacity_hold(&refusal), "{refusal}");
            assert!(refusal.contains("3/3"), "{refusal}");
        }
        assert_eq!(
            with_inventory(
                AdmissionScope::AutomaticReviewRestore,
                || panic!("a check of finished work waits for no number"),
                || Ok("checked")
            ),
            Ok("checked")
        );
    }

    /// work-slots FR-014 and AC-008: the makers wait for their review in the
    /// places they hold, so one review starts above the number.
    #[test]
    fn one_review_starts_while_the_makers_hold_every_place() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        crate::machine_agent_settings::set_workers(Some(1), Some(true), "now").unwrap();
        use MachineSessionRole::{Implementation, Review};
        let maker = on_issue("project-a", Implementation, 10);
        let second = on_issue("project-a", Implementation, 11);
        assert_eq!(
            unattended(std::slice::from_ref(&maker), true),
            Ok("started")
        );
        // Also after the number was lowered below what works.
        assert_eq!(unattended(&[maker.clone(), second], true), Ok("started"));
        let review = on_issue("project-a", Review, 10);
        for (running, review) in [
            (&[maker.clone()][..], false),
            (&[maker.clone(), review], true),
        ] {
            let refusal = unattended(running, review).unwrap_err();
            assert!(is_manual_capacity_hold(&refusal), "{refusal}");
        }
    }

    /// work-slots FR-014 and AC-020: the number was lowered while three
    /// projects had one task each, and every one waits for its review. No
    /// place comes free by itself, so one review starts.
    #[test]
    fn one_review_starts_when_the_work_of_every_project_waits_above_the_number() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        use crate::AutonomousPhase::{Implementing, Reviewing};
        use MachineSessionRole::{Implementation, Pm, Review};
        let running = [
            worker("project-a", Pm),
            on_issue("project-a", Implementation, 10),
            on_issue("project-b", Implementation, 20),
            on_issue("project-c", Implementation, 30),
        ];
        let refused = |running: &[MachineSessionObservation], review| {
            let refusal = unattended(running, review).unwrap_err();
            assert!(is_manual_capacity_hold(&refusal), "{refusal}");
        };
        for lowers_when_busy in [true, false] {
            crate::machine_agent_settings::set_workers(Some(2), Some(lowers_when_busy), "now")
                .unwrap();
            for (project, issue) in [("project-a", 10), ("project-b", 20), ("project-c", 30)] {
                tasks(project, vec![task(issue, Reviewing)]);
            }
            measured(9, 9, 9, false);
            assert_eq!(unattended(&running, true), Ok("started"));
            refused(&running, false);
            // Never a second one, whichever project it belongs to.
            let mut above = running.to_vec();
            above.push(on_issue("project-c", Review, 30));
            refused(&above, true);
            refused(&above, false);
            // It ended: the number is the old one, and the next one has its turn.
            assert_eq!(unattended(&running, true), Ok("started"));

            // One of the others still works, and makes room when it ends.
            tasks("project-c", vec![task(30, Implementing)]);
            refused(&running, true);
            tasks("project-c", vec![task(30, Reviewing)]);
            // A person started it, or has one more conversation open.
            let mut by_hand = running.clone();
            by_hand[3].monitor_owned = false;
            refused(&by_hand, true);
            let mut one_more = running.to_vec();
            one_more.push(worker("project-c", Implementation));
            refused(&one_more, true);
            // The computer has no room, or nobody knows whether it has.
            for (ram, disk, memory_critical) in [(4, 9, false), (9, 4, false), (9, 9, true)] {
                measured(9, ram, disk, memory_critical);
                refused(&running, true);
            }
            fs::remove_file(gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json"))
                .unwrap();
            refused(&running, true);
        }
        // Not everything that runs could be read. With no measured budget the
        // number alone decides, and it holds.
        crate::machine_agent_settings::set_workers(Some(2), Some(true), "now").unwrap();
        measured(9, 9, 9, false);
        let path = gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json");
        let mut sample: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        sample["machine_budget"] = serde_json::Value::Null;
        fs::write(&path, sample.to_string()).unwrap();
        let start = |uncertainties: Vec<SessionObservationUncertainty>| {
            with_inventory(
                AdmissionScope::Monitor {
                    unattended: true,
                    review: Some(Path::new("project-a")),
                },
                || MachineSessionInventory {
                    sessions: running.to_vec(),
                    uncertainties,
                },
                || Ok("started"),
            )
        };
        assert_eq!(start(Vec::new()), Ok("started"));
        assert!(start(vec![SessionObservationUncertainty {
            runtime_path: PathBuf::from("1/unread.json"),
            session_id: None,
            reason: "session_unreadable".into(),
        }])
        .is_err());
    }

    /// What the last sample of this computer says.
    fn measured(budget: usize, ram: usize, disk: usize, memory_critical: bool) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let path = gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let constraint = |resource: &str, capacity: usize| {
            serde_json::json!({
                "resource": resource,
                "capacity": capacity,
                "binding": capacity == budget,
                "reason": ""
            })
        };
        let sample = serde_json::json!({
            "observed_at": now,
            "expires_at": now + 30,
            "memory_critical": memory_critical,
            "machine_budget": budget,
            "constraints": [
                constraint("cpu", budget),
                constraint("ram", ram),
                constraint("disk", disk),
            ],
        });
        fs::write(path, sample.to_string()).unwrap();
    }

    /// What the scheduler of `project` keeps of its tasks.
    fn tasks(project: &str, records: Vec<crate::AutonomousIssueRecord>) {
        let path = crate::scheduler_prefs_path_for_repo_path(Path::new(project));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let prefs = crate::scheduler::SchedulerPrefs {
            autonomous_records: records,
            ..Default::default()
        };
        crate::scheduler::save_scheduler_prefs(&path, &prefs).unwrap();
    }

    fn task(issue: u64, phase: crate::AutonomousPhase) -> crate::AutonomousIssueRecord {
        let mut record = crate::AutonomousIssueRecord::new(issue);
        record.phase = phase;
        record
    }

    fn on_issue(project: &str, role: MachineSessionRole, issue: u64) -> MachineSessionObservation {
        let mut session = worker(project, role);
        session.session.issue_number = Some(issue);
        session.monitor_owned = true;
        session
    }

    fn unattended(
        running: &[MachineSessionObservation],
        review: bool,
    ) -> Result<&'static str, String> {
        with_inventory(
            AdmissionScope::Monitor {
                unattended: true,
                review: review.then_some(Path::new("project-a")),
            },
            || MachineSessionInventory {
                sessions: running.to_vec(),
                ..Default::default()
            },
            || Ok("started"),
        )
    }

    /// work-slots FR-014 and AC-008: the Project Managers and the makers use
    /// up what the load of the computer leaves, and every maker waits for its
    /// review. One review starts above it, never a second one, and the number
    /// is the old one again when it ended.
    #[test]
    fn one_review_starts_above_the_measured_room_while_every_maker_waits() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        crate::machine_agent_settings::set_workers(Some(8), Some(true), "now").unwrap();
        use crate::AutonomousPhase::{Implementing, Reviewing};
        use MachineSessionRole::{Implementation, Pm, Review};
        let mut held = task(20, Implementing);
        held.review_dispatch_hold = Some(crate::scheduler::AutonomousReviewDispatchHold {
            reason: "max_active reached".into(),
            since: "now".into(),
            maker_waits: true,
        });
        tasks("project-a", vec![task(10, Reviewing)]);
        tasks("project-b", vec![held]);
        let full = vec![
            worker("project-a", Pm),
            on_issue("project-a", Implementation, 10),
            on_issue("project-b", Implementation, 20),
        ];
        let assert_full = |running: &[MachineSessionObservation], review, shown: &str| {
            let refusal = unattended(running, review).unwrap_err();
            assert!(is_auto_capacity_hold(&refusal), "{refusal}");
            assert!(refusal.contains(shown), "{refusal}");
        };

        measured(3, 9, 9, false);
        assert_full(&full, false, "3/3");
        assert_eq!(unattended(&full, true), Ok("started"));
        let mut above = full.clone();
        above.push(on_issue("project-a", Review, 10));
        assert_full(&above, true, "4/3");
        assert_full(&above, false, "4/3");
        // It ended: the number is the old one, and the next review has its turn.
        assert_full(&full, false, "3/3");
        assert_eq!(unattended(&full, true), Ok("started"));
        // A review that was open when gwt ended comes back by the same rule.
        let restore = |running: &[MachineSessionObservation]| {
            with_inventory(
                AdmissionScope::AutomaticReviewRestore,
                || MachineSessionInventory {
                    sessions: running.to_vec(),
                    ..Default::default()
                },
                || Ok("restored"),
            )
        };
        assert_eq!(restore(&full), Ok("restored"));
        assert!(is_auto_capacity_hold(&restore(&above).unwrap_err()));
        // One more Project Manager was opened, which no limit holds back.
        let mut more = full.clone();
        more.push(worker("project-b", Pm));
        assert_eq!(unattended(&more, true), Ok("started"));
        assert_full(&more, false, "4/3");
        // The number a person set still holds for everything but a review.
        crate::machine_agent_settings::set_workers(Some(2), Some(true), "later").unwrap();
        measured(9, 9, 9, false);
        assert!(is_manual_capacity_hold(
            &unattended(&full, false).unwrap_err()
        ));
        assert!(is_manual_capacity_hold(
            &unattended(&above, true).unwrap_err()
        ));
    }

    /// work-slots FR-014: what still works ends by itself and makes room, and
    /// a computer without room takes nothing on.
    #[test]
    fn no_review_starts_above_the_measured_room_while_a_maker_works_or_the_room_is_gone() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        crate::machine_agent_settings::set_workers(Some(8), Some(true), "now").unwrap();
        use crate::AutonomousPhase::{Delivering, Implementing, NeedsHuman, Reviewing};
        use MachineSessionRole::{Implementation, Pm};
        let running = |other: Option<u64>| {
            let mut second = worker("project-b", Implementation);
            second.session.issue_number = other;
            // Only what no scheduler started has no task here.
            second.monitor_owned = other.is_some();
            [
                worker("project-a", Pm),
                on_issue("project-a", Implementation, 10),
                second,
            ]
        };
        let hold = |maker_waits| crate::scheduler::AutonomousReviewDispatchHold {
            reason: "held".into(),
            since: "now".into(),
            maker_waits,
        };
        let mut failed_review = task(20, Implementing);
        failed_review.review_dispatch_hold = Some(hold(false));
        let mut passed = task(20, Reviewing);
        passed.review_passed = Some(true);
        let mut moved_on = task(20, Delivering);
        moved_on.review_dispatch_hold = Some(hold(true));
        tasks("project-a", vec![task(10, Reviewing)]);
        measured(3, 9, 9, false);
        for record in [
            task(20, Implementing),
            task(20, NeedsHuman),
            failed_review,
            passed,
            moved_on,
        ] {
            let phase = record.phase;
            tasks("project-b", vec![record]);
            assert!(
                is_auto_capacity_hold(&unattended(&running(Some(20)), true).unwrap_err()),
                "{phase:?}"
            );
        }
        tasks("project-b", vec![task(20, Reviewing)]);
        // Started by hand, and one that no scheduler knows.
        assert!(unattended(&running(None), true).is_err());
        assert!(unattended(&running(Some(21)), true).is_err());
        let path = crate::scheduler_prefs_path_for_repo_path(Path::new("project-b"));
        let readable = fs::read(&path).unwrap();
        fs::write(&path, "{").unwrap();
        assert!(unattended(&running(Some(20)), true).is_err());
        fs::write(&path, readable).unwrap();

        for (budget, ram, disk, critical) in [
            (3, 3, 9, false),
            (3, 9, 3, false),
            (3, 9, 9, true),
            (0, 9, 9, false),
        ] {
            measured(budget, ram, disk, critical);
            assert!(
                is_auto_capacity_hold(&unattended(&running(Some(20)), true).unwrap_err()),
                "{budget} {ram} {disk} {critical}"
            );
        }
        measured(3, 4, 4, false);
        let mut started = running(Some(20)).to_vec();
        assert_eq!(unattended(&started, true), Ok("started"));
        // A person opened a conversation on a task that waits for its review.
        measured(3, 9, 9, false);
        let mut by_hand = on_issue("project-b", Implementation, 20);
        by_hand.monitor_owned = false;
        let mut with_person = started.clone();
        with_person.push(by_hand.clone());
        assert!(unattended(&with_person, true).is_err());
        started[2] = by_hand;
        assert!(unattended(&started, true).is_err());
        // A review that nothing marks as one is no second maker of its task.
        started[2] = on_issue("project-b", Implementation, 20);
        assert_eq!(unattended(&started, true), Ok("started"));
        started.push(on_issue("project-b", Implementation, 20));
        assert!(unattended(&started, true).is_err());
        // Neither the process nor the saved Session of one can be read.
        let refusal = with_inventory(
            AdmissionScope::Monitor {
                unattended: true,
                review: Some(Path::new("project-a")),
            },
            || MachineSessionInventory {
                sessions: started[..3].to_vec(),
                uncertainties: vec![SessionObservationUncertainty {
                    runtime_path: PathBuf::from("1/unread.json"),
                    session_id: None,
                    reason: "session_unreadable".into(),
                }],
            },
            || Ok("started"),
        )
        .unwrap_err();
        assert!(is_auto_capacity_hold(&refusal), "{refusal}");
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
                AdmissionScope::Monitor {
                    unattended: true,
                    review: None,
                },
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
                AdmissionScope::Monitor {
                    unattended: true,
                    review: None,
                },
                inventory,
                || Ok("recovered")
            )
            .unwrap(),
            "recovered"
        );
        manual(2);
        let refusal = with_inventory(
            AdmissionScope::Monitor {
                unattended: true,
                review: None,
            },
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
                AdmissionScope::Monitor {
                    unattended: true,
                    review: None,
                },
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
            AdmissionScope::Monitor {
                unattended: true,
                review: None,
            },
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
        crate::machine_agent_settings::set(None, SchedulerMaxActiveChangeSource::Gui, "now")
            .unwrap();
        assert_eq!(
            with_inventory(
                AdmissionScope::Monitor {
                    unattended: true,
                    review: None,
                },
                || MachineSessionInventory {
                    uncertainties: vec![SessionObservationUncertainty {
                        runtime_path: PathBuf::from("unknown.json"),
                        session_id: None,
                        reason: "child_identity_missing".into(),
                    }],
                    ..Default::default()
                },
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
                AdmissionScope::Monitor {
                    unattended: true,
                    review: None,
                },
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
            AdmissionScope::Monitor {
                unattended: true,
                review: None,
            },
            || -> Result<(), String> { panic!("the live worker already occupies the Manual slot") },
        )
        .unwrap_err();
        assert!(refusal.contains("1/1"), "{refusal}");
    }
}
