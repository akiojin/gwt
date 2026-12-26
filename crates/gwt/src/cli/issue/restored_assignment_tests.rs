//! Issue #8949: a restart restores each cohabiting seat under its reservation.

use super::*;
use crate::agent_names::AgentMemberAssignment;
use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
use gwt_core::workspace_projection as work;
use serde_json::{json, Value};
use std::path::PathBuf;

const ISSUE: u64 = 42;
const PM: &str = "restore-pm";
const BRANCH: &str = "work/issue-42";

struct Project {
    temp: tempfile::TempDir,
    _home: ScopedGwtHome,
    root: PathBuf,
    sessions: PathBuf,
}

impl Project {
    /// Members `first` and `second` implement Issue 42 in one worktree.
    fn new() -> Self {
        Self::with_members(3)
    }

    fn with_members(size: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(&root);
        let branch = gwt_core::test_support::fixture_git_command(&root)
            .args(["branch", "-M", BRANCH])
            .status()
            .unwrap();
        assert!(branch.success());
        let root = dunce::canonicalize(root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size },
            None,
        )
        .unwrap();
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&root),
            crate::pm_registry::PmRegistration {
                session_id: PM.into(),
                agent_id: "codex".into(),
                worktree_path: temp.path().join("pm").to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let project = Self {
            temp,
            _home: home,
            root,
            sessions,
        };
        for seat in ["first", "second"] {
            project.assign(seat);
        }
        project
    }

    fn prefs_path(&self) -> PathBuf {
        crate::scheduler_prefs_path_for_repo_path(&self.root)
    }

    fn reserve(&self, reservation: &str, issue: u64) -> Result<String, String> {
        crate::agent_names::reserve_project_member(
            &self.root,
            &self.sessions,
            reservation,
            Some(issue),
            None,
            None,
            None,
        )
        .map(|member| member.agent_member_id)
    }

    /// Reserve a member for one more launch of Issue 42.
    fn reserve_launch(&self, reservation: &str, delivery: Option<&str>) -> String {
        crate::agent_names::reserve_project_member(
            &self.root,
            &self.sessions,
            reservation,
            Some(ISSUE),
            None,
            delivery,
            None,
        )
        .unwrap()
        .agent_member_id
    }

    /// Open a new conversation for the reserved `member`.
    fn open(&self, reservation: &str, member: &str) {
        self.save_session(reservation, Some(member.into()), None);
        crate::agent_names::bind_project_member_session(
            &self.root,
            member,
            reservation,
            reservation,
        )
        .unwrap();
    }

    fn holds(&self, reservations: &[&str]) -> Vec<bool> {
        reservations
            .iter()
            .map(|reservation| self.seat(reservation).is_some())
            .collect()
    }

    fn assign(&self, seat: &str) {
        let member = self.reserve(seat, ISSUE).unwrap();
        self.save_session(seat, Some(member.clone()), None);
        crate::agent_names::bind_project_member_session(&self.root, &member, seat, seat).unwrap();
    }

    fn save_session(&self, id: &str, member: Option<String>, source: Option<&str>) {
        let agent = self
            .roster()
            .members
            .iter()
            .find(|candidate| Some(&candidate.agent_member_id) == member.as_ref())
            .and_then(|member| member.agent_id.clone());
        let mut session = gwt_agent::Session::new(
            &self.root,
            BRANCH,
            if agent.as_deref() == Some("claude") {
                gwt_agent::AgentId::ClaudeCode
            } else {
                gwt_agent::AgentId::Codex
            },
        );
        session.id = id.into();
        session.linked_issue_number = Some(ISSUE);
        session.project_state_root = Some(self.root.clone());
        session.agent_name = Some(format!("Seat {id}"));
        session.agent_member_id = member;
        session.agent_session_id = Some(format!("conversation-{}", source.unwrap_or(id)));
        session.restore_window_on_startup = true;
        session.restore_source_session_id = source.map(str::to_string);
        session.update_status(gwt_agent::AgentStatus::Running);
        session.save(&self.sessions).unwrap();
    }

    fn session(&self, id: &str) -> gwt_agent::Session {
        gwt_agent::Session::load(&self.sessions.join(format!("{id}.toml"))).unwrap()
    }

    fn roster(&self) -> crate::agent_names::AgentRoster {
        // Any reader may reap a dead assignment, so always look through one.
        crate::agent_names::read_project_roster(&self.root, &self.sessions).unwrap()
    }

    fn seat(&self, reservation: &str) -> Option<(String, AgentMemberAssignment)> {
        self.roster().members.into_iter().find_map(|member| {
            let assignment = member.assignment?;
            (assignment.reservation_id == reservation)
                .then_some((member.agent_member_id, assignment))
        })
    }

    /// The host that reserved every seat is gone.
    fn restart(&self) {
        crate::try_mutate_scheduler_prefs(&self.prefs_path(), |prefs| {
            for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                if let Some(assignment) = member.assignment.as_mut() {
                    assignment.host_pid = u32::MAX - 7;
                    assignment.host_started_at = Some(1);
                }
            }
            Ok(())
        })
        .unwrap();
    }

    /// The owner's preparation in a worktree another seat already runs in.
    fn prepare(&self, id: &str, origin: gwt_agent::SessionLaunchOrigin) -> Result<String, String> {
        let source = self.session(id);
        let mut restore = crate::project_runtime::installation::OwnerSavedSessionRestore {
            request: Value::Null,
            source: source.clone(),
            origin,
            account_switch: None,
            registry: std::sync::Arc::new(std::sync::Mutex::new(
                crate::WindowRegistry::from_persisted(
                    crate::load_workspace_state(&crate::workspace_state_path(&self.root)).unwrap(),
                ),
            )),
            placeholders: Vec::new(),
            worktree_reserved: true,
            registry_after: None,
            launch_started: false,
            member_reservation: None,
            pm_prior_assignment: None,
            refusal: None,
        };
        let mut config = gwt_agent::AgentLaunchBuilder::new(source.agent_id).build();
        let result = crate::project_runtime::installation::prepare_owner_saved_session_restore(
            &self.root,
            &self.sessions,
            &mut restore,
            &mut config,
            &mut Default::default(),
            &std::sync::atomic::AtomicBool::new(true),
        );
        if let Err(detail) = result {
            crate::project_runtime::installation::finish_owner_restore_failure(
                &self.root,
                &self.sessions,
                &mut restore,
                &detail,
            )
            .unwrap();
            return Err(restore.refusal.map_or(detail, |refusal| refusal.code));
        }
        Ok(restore.member_reservation.unwrap().1)
    }

    /// The whole restore: `after` continues the conversation of `before`.
    fn restore(&self, before: &str, after: &str) -> String {
        let reservation = self
            .prepare(before, gwt_agent::SessionLaunchOrigin::AutomaticRestore)
            .unwrap();
        self.bind_restored(&reservation, before, after);
        reservation
    }

    /// The prepared restore opens `after` in place of `before`.
    fn bind_restored(&self, reservation: &str, before: &str, after: &str) {
        let member = self.seat(reservation).unwrap().0;
        self.save_session(after, Some(member.clone()), Some(before));
        crate::agent_names::bind_project_member_session(&self.root, &member, reservation, after)
            .unwrap();
        crate::project_runtime::installation::mark_auto_resume_source_completed(
            &self.sessions,
            before,
        );
    }

    fn call(&self, session: &str, operation: &str, params: Value) -> Result<Value, String> {
        let _caller = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
        let crate::cli::CliCommand::Issue(command) =
            crate::cli::json_envelope::parse_operation(operation, &params)
                .map_err(|error| format!("{error:?}"))?
        else {
            panic!("expected an Issue command")
        };
        let mut out = String::new();
        run(
            &mut crate::cli::TestEnv::new(self.root.clone()),
            command,
            &mut out,
        )
        .map_err(|error| error.to_string())?;
        Ok(serde_json::from_str(out.trim()).unwrap())
    }

    /// `session` records what it knows about PR 77 in the shared worktree.
    fn record_pr(&self, session: &str, state: gwt_git::pr_status::PrState) -> Result<(), String> {
        let _caller = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
        let mut env = crate::cli::TestEnv::new(self.temp.path().join("cache"));
        env.repo_path = self.root.clone();
        crate::cli::pr::record_mutated_workspace_pr_metadata(
            &mut env,
            &gwt_git::PrStatus {
                check_counts: None,
                number: 77,
                title: "Seat PR".into(),
                state,
                url: "https://example.com/t/trusted-store/pull/77".into(),
                head_ref_name: BRANCH.into(),
                created_at: None,
                ci_status: "PENDING".into(),
                mergeable: "UNKNOWN".into(),
                merge_state_status: "UNKNOWN".into(),
                review_status: "REVIEW_REQUIRED".into(),
            },
            None,
            None,
            false,
        )
        .map_err(|error| error.to_string())
    }

    /// `session` starts the Work whose row records the PR.
    fn start_work(&self, session: &str) {
        let mut start = work::WorkEvent::new(
            work::WorkEventKind::Start,
            "work-42",
            "2026-12-23T00:00:00Z".parse().unwrap(),
        );
        start.agent_session_id = Some(session.into());
        start.execution_container = Some(work::WorkspaceExecutionContainerRef {
            branch: Some(BRANCH.into()),
            worktree_path: Some(self.root.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        work::record_workspace_work_event(&self.root, start).unwrap();
        let mut current = work::WorkspaceProjection::default_for_project(&self.root);
        current.id = "work-42".into();
        work::save_workspace_projection(&self.root, &current).unwrap();
    }

    fn work_row(&self) -> work::WorkItem {
        work::load_workspace_work_items(&self.root)
            .unwrap()
            .unwrap()
            .work_items
            .into_iter()
            .find(|item| item.id == "work-42")
            .unwrap()
    }
}

/// AC-1: both seats come back under their own reservation, once each. AC-2: a
/// past window of the same worktree without an assignment does not.
#[test]
fn cohabiting_seats_are_restored_under_the_same_reservation() {
    let project = Project::new();
    project
        .call(
            PM,
            "issue.monitor.assignment.set_scope",
            json!({"reservation_id": "second", "areas": ["GUI"], "shared": []}),
        )
        .unwrap();
    let before = ["first", "second"].map(|seat| project.seat(seat).unwrap());
    project.save_session("past", None, None);
    project.restart();

    for (seat, (member, assignment)) in ["first", "second"].into_iter().zip(before) {
        let restored = format!("{seat}-restored");
        assert_eq!(project.restore(seat, &restored), seat);
        let (now, after) = project.seat(seat).unwrap();
        assert_eq!(now, member);
        assert_eq!(after.session_id.as_deref(), Some(restored.as_str()));
        assert_eq!(after.issue_number, Some(ISSUE));
        assert_eq!(after.scope, assignment.scope);
        // The same conversation never opens twice.
        assert!(project
            .prepare(seat, gwt_agent::SessionLaunchOrigin::UserRestart)
            .is_err());
        assert_eq!(project.seat(seat).unwrap().1, after);
    }
    assert_eq!(
        project
            .prepare("past", gwt_agent::SessionLaunchOrigin::AutomaticRestore)
            .unwrap_err(),
        "worktree_already_restoring"
    );
}

/// AC-3: the restored Session goes on writing the same Work row; a late write
/// of the Session it replaced is refused and changes nothing.
#[test]
fn a_restored_session_keeps_recording_its_pr_and_its_predecessor_cannot() {
    use gwt_git::pr_status::PrState;
    let project = Project::new();
    project.start_work("first");
    project.record_pr("first", PrState::Open).unwrap();
    assert_eq!(
        project.work_row().execution_containers[0].pr_number,
        Some(77)
    );

    project.restart();
    assert_eq!(project.restore("first", "first-restored"), "first");
    let before = project.work_row();
    let refused = project.record_pr("first", PrState::Closed).unwrap_err();
    assert!(refused.contains("first-restored"), "{refused}");
    assert_eq!(project.work_row(), before);

    project
        .record_pr("first-restored", PrState::Closed)
        .unwrap();
    let row = project.work_row();
    assert_eq!(row.execution_containers.len(), 1);
    assert_eq!(
        row.execution_containers[0].pr_state.as_deref(),
        Some("CLOSED")
    );
    // The other seat of the worktree is not affected.
    project.record_pr("second", PrState::Open).unwrap();

    // Issue #8985: the next restore is prepared, and its Session is not bound.
    project.restart();
    let reservation = project
        .prepare(
            "first-restored",
            gwt_agent::SessionLaunchOrigin::AutomaticRestore,
        )
        .unwrap();
    assert_eq!(reservation, "first");
    let before = project.work_row();
    let refused = project.record_pr("first", PrState::Closed).unwrap_err();
    assert!(refused.contains("first-restored"), "{refused}");
    assert_eq!(project.work_row(), before);

    project.bind_restored("first", "first-restored", "first-again");
    for replaced in ["first", "first-restored"] {
        let refused = project.record_pr(replaced, PrState::Closed).unwrap_err();
        assert!(refused.contains("first-again"), "{refused}");
    }
    assert_eq!(project.work_row(), before);
    project.record_pr("first-again", PrState::Closed).unwrap();
    let row = project.work_row();
    assert_eq!(row.execution_containers.len(), 1);
    assert_eq!(
        row.execution_containers[0].pr_state.as_deref(),
        Some("CLOSED")
    );
}

/// AC-4: a refused seat keeps its member away from other Issues, however long
/// it waits, until its conversation is restored or the PM releases it.
#[test]
fn a_refused_seat_keeps_its_member_until_restored_or_released() {
    let project = Project::new();
    let (waiting, _) = project.seat("first").unwrap();
    project.restart();
    project.restore("second", "second-restored");
    // The owner refuses the restore and stops retrying the source by itself.
    project
        .prepare("first", gwt_agent::SessionLaunchOrigin::AutomaticRestore)
        .unwrap();
    let mut source = project.session("first");
    crate::agent_names::release_project_member(&project.root, &project.sessions, &waiting, "first")
        .unwrap();
    source.restore_window_on_startup = false;
    source.save(&project.sessions).unwrap();

    let other = project.reserve("other", 7).unwrap();
    assert_ne!(other, waiting);
    assert!(project.reserve("third", 8).is_err(), "nobody else is idle");
    assert_eq!(project.seat("first").unwrap().0, waiting);

    // Neither another automatic request nor a failed attempt loses the seat.
    assert_eq!(
        project.prepare("first", gwt_agent::SessionLaunchOrigin::AutomaticRestore),
        Err("window_closed".into())
    );
    assert_eq!(project.seat("first").unwrap().0, waiting);
    assert_eq!(
        project.prepare("first", gwt_agent::SessionLaunchOrigin::UserRestart),
        Ok("first".into())
    );
    assert!(project.reserve("third", 8).is_err());
    crate::agent_names::release_project_member(&project.root, &project.sessions, &waiting, "first")
        .unwrap();
    assert!(project.reserve("third", 8).is_err());

    let release = |session: &str, reservation: &str| {
        project.call(
            session,
            "issue.monitor.assignment.release",
            json!({"reservation_id": reservation}),
        )
    };
    let refused = release("second-restored", "first").unwrap_err();
    assert!(refused.contains("registered project PM"), "{refused}");
    release(PM, "first").unwrap();
    assert!(project.seat("first").is_none());
    assert_eq!(project.reserve("third", 8).unwrap(), waiting);
    // Only a seat that waits for its restore can be released this way.
    assert!(release(PM, "third").is_err());
}

/// work-slots FR-011: a conversation that waits uses no slot, so as many
/// others as before can work beside it.
#[test]
fn a_place_is_kept_beside_every_conversation_that_waits() {
    let project = Project::new();
    let size = || project.roster().members.len();
    // The two seats of the Issue work, and one more is idle.
    assert!(crate::agent_names::ensure_places(3).unwrap());
    assert_eq!(size(), 3);

    project.restart();
    project.roster();
    assert!(crate::agent_names::ensure_places(3).unwrap());
    assert_eq!(size(), 5);
    let started: Vec<_> = (7..10)
        .map(|issue| project.reserve(&format!("next-{issue}"), issue))
        .collect();
    assert!(started.iter().all(Result::is_ok), "{started:?}");
    assert!(project.reserve("one-more", 10).is_err());
    assert_eq!(project.holds(&["first", "second"]), [true, true]);
}

/// work-slots FR-007: a computer without a project has no list yet that could
/// hold the places, so they are made once there is one.
#[test]
fn places_wait_for_the_first_project() {
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    assert!(!crate::agent_names::ensure_places(2).unwrap());
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let places = || {
        crate::agent_names::read_project_roster(&root, &sessions)
            .unwrap()
            .enabled_count()
    };
    assert_eq!(places(), 1);
    assert!(crate::agent_names::ensure_places(2).unwrap());
    assert_eq!(places(), 2);
}

/// Issue #8986 AC-1 / AC-2: the Session of another member ends the wait of
/// every seat of its Issue. The conversations stay on record as past windows.
#[test]
fn a_takeover_gives_up_the_waiting_seats_of_its_issue() {
    use gwt_git::pr_status::PrState;
    let project = Project::new();
    project.start_work("first");
    project.record_pr("first", PrState::Open).unwrap();
    let before = ["first", "second"].map(|seat| project.seat(seat).unwrap().0);
    project.restart();

    let member = project.reserve_launch("takeover", Some("queue-delivery"));
    assert!(!before.contains(&member));
    assert_eq!(project.holds(&["first", "second"]), [true, true]);
    project.open("takeover", &member);
    assert_eq!(
        project.holds(&["first", "second", "takeover"]),
        [false, false, true]
    );

    let row = project.work_row();
    for seat in ["first", "second"] {
        let refused = project.record_pr(seat, PrState::Closed).unwrap_err();
        assert!(refused.contains("takeover"), "{refused}");
        assert_eq!(
            project.prepare(seat, gwt_agent::SessionLaunchOrigin::AutomaticRestore),
            Err("worktree_already_restoring".into())
        );
        assert_eq!(
            project.session(seat).agent_session_id,
            Some(format!("conversation-{seat}"))
        );
    }
    assert_eq!(project.work_row(), row);
    project.record_pr("takeover", PrState::Closed).unwrap();

    let mut next = [7, 8].map(|issue| project.reserve(&format!("next-{issue}"), issue).unwrap());
    let mut before = before;
    next.sort();
    before.sort();
    assert_eq!(next, before);
}

/// Issue #8986 AC-3 / AC-4: a launch that ends before its Session is bound, an
/// additional one next to a running seat and a reviewer replace nobody.
#[test]
fn a_launch_that_takes_nothing_over_keeps_the_waiting_seat() {
    for case in ["failed", "marked", "by hand", "resumed", "reviewer"] {
        let project = Project::new();
        project.restart();
        if matches!(case, "marked" | "by hand") {
            project.restore("second", "second-restored");
        }
        if case == "marked" {
            crate::try_mutate_scheduler_prefs(&project.prefs_path(), |prefs| {
                prefs.launch_reservations.push(
                    serde_json::from_value(json!({
                        "reservation_id": "added", "issue_number": ISSUE, "alongside": true,
                        "requested_at": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    }))
                    .unwrap(),
                );
                Ok(())
            })
            .unwrap();
        }
        if case == "reviewer" {
            let agent = project.session("first").agent_id;
            let reviewer = crate::agent_names::reserve_review_member(
                &project.root,
                &project.sessions,
                "new",
                ISSUE,
                agent.command(),
                &Default::default(),
            )
            .unwrap();
            project.open("new", &reviewer.agent_member_id);
        } else {
            let delivery = match case {
                "failed" => Some("queue-delivery"),
                "marked" => Some("added"),
                _ => None,
            };
            let member = project.reserve_launch("new", delivery);
            if case == "failed" {
                crate::agent_names::release_project_member(
                    &project.root,
                    &project.sessions,
                    &member,
                    "new",
                )
                .unwrap();
            } else if case == "resumed" {
                // A past conversation continues; it takes over nobody's work.
                project.save_session("past", Some(member.clone()), None);
                let mut past = project.session("past");
                past.session_mode = gwt_agent::SessionMode::Resume;
                past.save(&project.sessions).unwrap();
                crate::agent_names::bind_project_member_session(
                    &project.root,
                    &member,
                    "new",
                    "past",
                )
                .unwrap();
            } else {
                project.open("new", &member);
            }
        }
        assert_eq!(
            project.holds(&["first", "second", "new"]),
            [true, true, case != "failed"],
            "{case}"
        );
        assert_eq!(
            project.restore("first", "first-restored"),
            "first",
            "{case}"
        );
    }
}

/// Issue #8986 AC-5: only a seat that still waits when the Session is bound is
/// given up. A running one and one being restored go on.
#[test]
fn a_takeover_leaves_running_and_opening_seats_alone() {
    let project = Project::with_members(4);
    project.assign("third");
    project.restart();
    let member = project.reserve_launch("takeover", Some("queue-delivery"));
    project.restore("first", "first-restored");
    project
        .prepare("second", gwt_agent::SessionLaunchOrigin::AutomaticRestore)
        .unwrap();
    let before = ["first", "second"].map(|seat| project.seat(seat).unwrap());

    project.open("takeover", &member);
    assert_eq!(
        ["first", "second"].map(|seat| project.seat(seat).unwrap()),
        before
    );
    assert!(project.seat("third").is_none());
    let (restoring, _) = &before[1];
    project.save_session("second-restored", Some(restoring.clone()), Some("second"));
    crate::agent_names::bind_project_member_session(
        &project.root,
        restoring,
        "second",
        "second-restored",
    )
    .unwrap();
    assert_eq!(
        project.holds(&["first", "second", "takeover"]),
        [true, true, true]
    );
}
