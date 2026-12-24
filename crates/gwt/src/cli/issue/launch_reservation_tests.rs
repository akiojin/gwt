//! Issue #8950: replayed and nominated `issue.monitor.launch_now`.

use super::*;
use crate::issue_monitor::{claim_alongside_launch, IssueMonitorState};
use gwt_core::test_support::ScopedGwtHome;
use serde_json::{json, Value};
use std::path::PathBuf;

const RUNNING: u64 = 42;
const QUEUED: u64 = 41;
const NEXT: u64 = 43;

struct Project {
    _temp: tempfile::TempDir,
    _home: ScopedGwtHome,
    root: PathBuf,
    sessions: PathBuf,
    members: Vec<String>,
}

impl Project {
    /// Issue 42 runs without any launch instruction; 41 and 43 are queued.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "--quiet"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/repo.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap()
                .success());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 4 },
            None,
        )
        .unwrap();
        let members = roster
            .members
            .iter()
            .map(|member| member.agent_member_id.clone())
            .collect::<Vec<_>>();
        let project = Self {
            _temp: temp,
            _home: home,
            root,
            sessions,
            members,
        };
        project.edit(|prefs| {
            for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                member.agent_id = Some("claude".into());
            }
            let profiles = project
                .members
                .iter()
                .map(|id| {
                    serde_json::from_value(json!({"agent_id": "claude", "agent_member_id": id}))
                        .unwrap()
                })
                .collect();
            prefs.set_launch_profile_pool(profiles);
            prefs.enabled = true;
            prefs.max_active_agents_mode = crate::issue_monitor::IssueMonitorMaxActiveMode::Manual;
            prefs.max_active_agents = 4;
            let mut monitor = IssueMonitorState::with_prefs(Default::default(), prefs.clone());
            monitor.terminal_queue_push(&[QUEUED, NEXT], "operator", "2026-12-23T00:00:00Z");
            *prefs = monitor.prefs();
        });
        project.observe_running(&[RUNNING]);
        project
    }

    fn edit(&self, change: impl FnOnce(&mut crate::IssueMonitorPrefs)) {
        crate::try_mutate_issue_monitor_prefs(&self.prefs_path(), |prefs| {
            change(prefs);
            Ok(())
        })
        .unwrap();
    }

    fn prefs_path(&self) -> PathBuf {
        crate::issue_monitor_prefs_path_for_repo_path(&self.root)
    }

    fn prefs(&self) -> crate::IssueMonitorPrefs {
        crate::load_issue_monitor_prefs(&self.prefs_path()).unwrap()
    }

    fn monitor(&self) -> IssueMonitorState {
        let mut monitor = IssueMonitorState::with_prefs(Default::default(), self.prefs());
        monitor.set_source_repository(Some(("example", "repo")));
        monitor.set_gui_connected(true);
        monitor
    }

    /// What the runtime census reports as physically running.
    fn observe_running(&self, issues: &[u64]) {
        self.edit(|prefs| {
            let mut monitor = IssueMonitorState::with_prefs(Default::default(), prefs.clone());
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
            monitor.record_monitor_runtime_counts(
                1,
                1,
                issues.iter().map(|number| (*number, 1)).collect(),
                now,
            );
            *prefs = monitor.prefs();
        });
    }

    fn launch_now(&self, params: Value) -> (i32, Value) {
        let crate::cli::CliCommand::Issue(command) =
            crate::cli::json_envelope::parse_operation("issue.monitor.launch_now", &params)
                .unwrap()
        else {
            panic!("expected an Issue command")
        };
        let mut env = crate::cli::TestEnv::new(self.root.clone());
        let mut out = String::new();
        let code = run(&mut env, command, &mut out).unwrap();
        (code, serde_json::from_str(out.trim()).unwrap())
    }

    /// Additional launches a fresh runtime offers to the GUI.
    fn offers(&self) -> usize {
        self.monitor()
            .take_pending_launch_requests()
            .iter()
            .filter(|request| {
                request.launch_session_strategy
                    == crate::IssueMonitorLaunchSessionStrategy::ExplicitAlongside
            })
            .count()
    }

    fn reserve(&self, token: &str, issue: u64, delivery: Option<&str>, member: usize) {
        crate::agent_names::reserve_project_member_for_agent(
            &self.root,
            &self.sessions,
            token,
            Some(issue),
            None,
            delivery,
            None,
            "claude",
            Some(&self.members[member]),
        )
        .unwrap();
    }

    fn open(&self, token: &str, issue: u64, delivery: Option<&str>, member: usize) -> String {
        self.reserve(token, issue, delivery, member);
        let session = gwt_agent::Session::new(
            &self.root,
            format!("work/issue-{issue}"),
            gwt_agent::AgentId::ClaudeCode,
        );
        session.save(&self.sessions).unwrap();
        self.bind(token, member, &session.id);
        session.id
    }

    fn bind(&self, token: &str, member: usize, session: &str) {
        crate::agent_names::bind_project_member_session(
            &self.root,
            &self.members[member],
            token,
            session,
        )
        .unwrap();
    }

    /// The GUI and the owner materialize one offered additional launch.
    fn materialize(&self, token: &str, member: usize) -> Option<String> {
        let id = claim_alongside_launch(&self.root, RUNNING, None, Some(&self.members[member]))
            .unwrap()?;
        Some(self.open(token, RUNNING, Some(&id), member))
    }

    fn end(&self, token: &str, member: usize, session: &str) {
        let mut saved =
            gwt_agent::Session::load(&self.sessions.join(format!("{session}.toml"))).unwrap();
        saved.record_terminal_stop();
        saved.save(&self.sessions).unwrap();
        crate::agent_names::release_project_member(
            &self.root,
            &self.sessions,
            &self.members[member],
            token,
        )
        .unwrap();
    }

    fn queued(&self) -> Vec<u64> {
        self.prefs()
            .terminal_queues
            .values()
            .flat_map(|queue| queue.entries.iter().map(|entry| entry.number))
            .collect()
    }
}

fn reservation_id(answer: &Value) -> String {
    answer["reservation"]["reservation_id"]
        .as_str()
        .unwrap_or_else(|| panic!("no reservation: {answer}"))
        .to_string()
}

/// AC-1 (queue), AC-3: the queue launch that answered the instruction is the
/// one a rebuilt instruction finds.
#[test]
fn replay_of_a_queue_launch_returns_its_session() {
    let project = Project::new();
    let (_, first) = project.launch_now(json!({"number": QUEUED}));
    let id = reservation_id(&first);
    let (_, waiting) = project.launch_now(json!({"number": QUEUED}));
    assert_eq!(reservation_id(&waiting), id, "one reservation while queued");

    let session = project.open("queue", QUEUED, Some("launch:queued"), 0);
    project.observe_running(&[RUNNING, QUEUED]);
    for params in [
        json!({"number": QUEUED}),
        json!({"number": QUEUED, "reservation_id": id}),
        // The first instruction already moved the order this guard names.
        json!({"number": QUEUED, "expected_priority_order": []}),
    ] {
        let (code, replay) = project.launch_now(params);
        assert_eq!(code, 0, "{replay}");
        assert_eq!(replay["reservation"]["status"], "running", "{replay}");
        assert_eq!(replay["reservation"]["session_id"], session.as_str());
        assert_eq!(replay["scan_requested"], false);
    }
    assert_eq!(project.prefs().launch_reservations.len(), 1);
    assert_eq!(project.offers(), 0, "a replay adds nobody");
}

/// AC-1 (additional member), AC-6.
#[test]
fn replay_of_an_additional_launch_opens_one_session() {
    let project = Project::new();
    let (_, first) = project.launch_now(json!({"number": RUNNING}));
    let id = reservation_id(&first);
    assert_eq!(project.offers(), 1, "the first instruction adds one");

    let (_, replay) = project.launch_now(json!({"number": RUNNING}));
    assert_eq!(reservation_id(&replay), id);
    let claimed = claim_alongside_launch(&project.root, RUNNING, None, Some(&project.members[0]));
    assert_eq!(claimed.unwrap().as_deref(), Some(id.as_str()));
    let (_, replay) = project.launch_now(json!({"number": RUNNING}));
    assert_eq!(replay["reservation"]["status"], "processing", "{replay}");
    assert_eq!(project.offers(), 0);
    assert_eq!(
        project.materialize("again", 1),
        None,
        "nothing left to claim"
    );

    let session = project.open("first", RUNNING, Some(&id), 0);
    for params in [
        json!({"number": RUNNING}),
        json!({"number": RUNNING, "reservation_id": id}),
    ] {
        let (code, replay) = project.launch_now(params);
        assert_eq!(code, 0, "{replay}");
        assert_eq!(replay["reservation"]["status"], "running");
        assert_eq!(replay["reservation"]["session_id"], session.as_str());
    }
    assert_eq!(project.prefs().launch_reservations.len(), 1);
    assert_eq!(project.offers(), 0);

    // AC-6: a new reservation or a nominated member still adds another one.
    let (_, more) = project.launch_now(json!({"number": RUNNING, "reservation_id": "more"}));
    assert_eq!(more["reservation"]["status"], "requested", "{more}");
    assert!(project.materialize("more", 1).is_some());
    let (_, named) =
        project.launch_now(json!({"number": RUNNING, "agent_member_id": project.members[2]}));
    assert_eq!(named["reservation"]["status"], "requested", "{named}");
    assert!(project.materialize("named", 2).is_some());
}

/// AC-2, AC-3.
#[test]
fn an_ended_reservation_answers_without_launching_or_queueing() {
    for cohabitant in [true, false] {
        let project = Project::new();
        project.launch_now(json!({"number": RUNNING, "reservation_id": "old"}));
        let session = project.materialize("old-owner", 0).unwrap();
        project.end("old-owner", 0, &session);
        project.observe_running(if cohabitant { &[RUNNING] } else { &[] });
        project.edit(|prefs| {
            prefs
                .terminal_queues
                .values_mut()
                .for_each(|queue| queue.entries.retain(|entry| entry.number != RUNNING));
        });

        let (code, late) = project.launch_now(json!({"number": RUNNING, "reservation_id": "old"}));
        assert_eq!(code, 0, "{late}");
        assert_eq!(late["reservation"]["status"], "ended", "{late}");
        assert_eq!(late["reservation"]["session_id"], session.as_str());
        assert_eq!(project.offers(), 0);
        assert!(!project.queued().contains(&RUNNING), "{cohabitant}");

        let (_, renewed) = project.launch_now(json!({"number": RUNNING, "reservation_id": "new"}));
        assert_eq!(renewed["reservation"]["status"], "requested", "{renewed}");
        assert_eq!(project.offers(), usize::from(cohabitant));
        assert!(project.queued().contains(&RUNNING));
    }
}

/// A restart is not a replay: the restored Session keeps the reservation.
#[test]
fn a_restored_session_continues_its_reservation() {
    let project = Project::new();
    project.launch_now(json!({"number": RUNNING, "reservation_id": "kept"}));
    let before = project.materialize("before", 0).unwrap();
    let mut saved =
        gwt_agent::Session::load(&project.sessions.join(format!("{before}.toml"))).unwrap();
    saved.update_status(gwt_agent::AgentStatus::Stopped);
    saved.restore_window_on_startup = true;
    saved.save(&project.sessions).unwrap();
    crate::agent_names::release_project_member(
        &project.root,
        &project.sessions,
        &project.members[0],
        "before",
    )
    .unwrap();
    let (_, waiting) = project.launch_now(json!({"number": RUNNING}));
    assert_eq!(waiting["reservation"]["status"], "restorable", "{waiting}");

    project.reserve("after", RUNNING, None, 0);
    let mut restored = gwt_agent::Session::new(
        &project.root,
        "work/issue-42",
        gwt_agent::AgentId::ClaudeCode,
    );
    restored.restore_source_session_id = Some(before);
    restored.save(&project.sessions).unwrap();
    project.bind("after", 0, &restored.id);
    let (_, replay) = project.launch_now(json!({"number": RUNNING, "reservation_id": "kept"}));
    assert_eq!(replay["reservation"]["status"], "running", "{replay}");
    assert_eq!(replay["reservation"]["session_id"], restored.id.as_str());
}

/// Issue #8986: the instruction of a seat somebody took over is over. It must
/// not answer for the Session that runs now.
#[test]
fn an_overtaken_launch_reservation_is_settled() {
    let project = Project::new();
    project.launch_now(json!({"number": NEXT, "reservation_id": "kept"}));
    let before = project.open("before", NEXT, Some("first-delivery"), 0);
    let mut saved =
        gwt_agent::Session::load(&project.sessions.join(format!("{before}.toml"))).unwrap();
    saved.agent_session_id = Some("conversation".into());
    saved.restore_window_on_startup = true;
    saved.save(&project.sessions).unwrap();
    project.edit(|prefs| {
        let members = &mut prefs.agent_roster.as_mut().unwrap().members;
        let assignment = members[0].assignment.as_mut().unwrap();
        assignment.host_pid = u32::MAX - 7;
        assignment.host_started_at = Some(1);
    });
    let (_, waiting) = project.launch_now(json!({"number": NEXT}));
    assert_eq!(waiting["reservation"]["status"], "restorable", "{waiting}");

    project.open("after", NEXT, Some("second-delivery"), 1);
    let (_, replay) = project.launch_now(json!({"number": NEXT, "reservation_id": "kept"}));
    assert_eq!(replay["reservation"]["status"], "failed", "{replay}");
    let (_, added) = project.launch_now(json!({"number": NEXT}));
    assert_ne!(reservation_id(&added), "kept", "{added}");
}

/// AC-4: the named member starts, or nobody does and the PM learns why.
#[test]
fn a_nominated_launch_starts_only_that_member() {
    let project = Project::new();
    let named = &project.members[2];
    let queue = project.queued();
    let (_, answer) = project.launch_now(json!({"number": RUNNING, "agent_member_id": named}));
    assert_eq!(
        answer["reservation"]["agent_member_id"],
        named.as_str(),
        "{answer}"
    );
    let (_, by_id) =
        project.launch_now(json!({"number": RUNNING, "reservation_id": reservation_id(&answer)}));
    assert_eq!(by_id["priority_updated"], false, "{by_id}");
    assert_eq!(project.queued(), queue, "the queue could start anyone");
    assert_eq!(project.offers(), 1);
    assert_eq!(
        project.materialize("other", 0),
        None,
        "nobody else may claim"
    );
    let session = project.materialize("named", 2).unwrap();
    let (_, replay) = project.launch_now(json!({"number": RUNNING, "agent_member_id": named}));
    assert_eq!(replay["reservation"]["session_id"], session.as_str());

    project.open("elsewhere", NEXT, None, 1);
    let before = project.prefs().launch_reservations;
    for (params, reason) in [
        (
            json!({"number": RUNNING, "agent_member_id": project.members[1]}),
            "nominated_member_unavailable",
        ),
        (
            json!({"number": RUNNING, "agent_member_id": "nobody"}),
            "nominated_member_unavailable",
        ),
        (
            json!({"number": QUEUED, "agent_member_id": project.members[3]}),
            "issue_not_running",
        ),
        (
            json!({"number": QUEUED, "reservation_id": before[0].reservation_id}),
            "reservation_mismatch",
        ),
    ] {
        let (code, refused) = project.launch_now(params);
        assert_eq!(code, 1, "{refused}");
        assert_eq!(refused["status"], "refused", "{refused}");
        assert_eq!(refused["reason"], reason, "{refused}");
        assert!(!refused["detail"].as_str().unwrap().is_empty());
    }
    assert_eq!(project.prefs().launch_reservations, before);
    assert_eq!(project.offers(), 0);
}

/// AC-4: a launch that fails later keeps its reason for the PM.
#[test]
fn a_failed_nominated_launch_reports_its_reason_and_starts_nobody() {
    let project = Project::new();
    let params = json!({
        "number": RUNNING, "agent_member_id": project.members[0], "reservation_id": "r"
    });
    project.launch_now(params.clone());
    claim_alongside_launch(&project.root, RUNNING, None, Some(&project.members[0])).unwrap();
    project.reserve("owner", RUNNING, Some("r"), 0);
    crate::agent_names::release_project_member(
        &project.root,
        &project.sessions,
        &project.members[0],
        "owner",
    )
    .unwrap();
    let (code, failed) = project.launch_now(params);
    assert_eq!(code, 1, "{failed}");
    assert_eq!(failed["reservation"]["status"], "failed");
    assert!(!failed["reservation"]["reason"].as_str().unwrap().is_empty());
    assert_eq!(project.offers(), 0);
}

/// AC-5.
#[test]
fn queue_refill_and_manual_launch_respect_a_nominated_launch() {
    let project = Project::new();
    project.launch_now(json!({"number": RUNNING, "agent_member_id": project.members[2]}));
    // The first Session ended and the Issue is back in the queue.
    project.observe_running(&[]);
    project.edit(|prefs| {
        let mut monitor = IssueMonitorState::with_prefs(Default::default(), prefs.clone());
        monitor.terminal_queue_push(&[RUNNING], "auto-refill", "2026-12-23T00:00:00Z");
        *prefs = monitor.prefs();
    });
    let refill = |project: &Project| {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let mut monitor = project.monitor();
        crate::scan_issue_monitor_candidates(
            &mut monitor,
            &[serde_json::from_value(json!({
                "number": RUNNING, "title": "Issue 42", "state": "open",
                "labels": ["auto-improve"], "updated_at": now, "url": "",
            }))
            .unwrap()],
            &now,
        );
        let held = monitor.agent_status_at(&now).inbox[0]
            .exclusion_reason
            .clone()
            .unwrap_or_default()
            .contains("nominated_launch_active");
        (
            held,
            monitor
                .next_launch_request(&now)
                .map(|request| request.issue_number),
        )
    };
    assert_eq!(refill(&project), (true, None), "while it is starting");

    // An independent manual launch of anyone else still works meanwhile.
    project.open("manual", NEXT, None, 0);
    assert!(crate::agent_names::reserve_project_member_for_agent(
        &project.root,
        &project.sessions,
        "steal",
        Some(QUEUED),
        None,
        None,
        None,
        "claude",
        Some(&project.members[2]),
    )
    .is_err());

    let session = project.materialize("named", 2).unwrap();
    assert_eq!(refill(&project), (true, None), "while its member works");
    project.end("named", 2, &session);
    assert!(!refill(&project).0, "the hold ends with the Session");
}

/// AC-6: a launch by hand answers no queue instruction, so the next one adds a
/// member instead of waiting for a queue launch that will not come.
#[test]
fn a_queue_instruction_does_not_swallow_an_additional_one_after_a_manual_launch() {
    let project = Project::new();
    let (_, first) = project.launch_now(json!({"number": QUEUED}));
    let old = reservation_id(&first);
    project.open("manual", QUEUED, None, 0);
    project.observe_running(&[RUNNING, QUEUED]);

    let (_, added) = project.launch_now(json!({"number": QUEUED}));
    assert_ne!(reservation_id(&added), old, "{added}");
    assert_eq!(added["reservation"]["status"], "requested", "{added}");
    assert_eq!(project.offers(), 1);
    let (_, replay) = project.launch_now(json!({"number": QUEUED}));
    assert_eq!(reservation_id(&replay), reservation_id(&added));
    assert_eq!(project.offers(), 1, "a replay adds nobody");

    let (code, late) = project.launch_now(json!({"number": QUEUED, "reservation_id": old}));
    assert_eq!(code, 1, "{late}");
    assert_eq!(late["reservation"]["status"], "failed", "{late}");
    assert!(late["reservation"]["reason"]
        .as_str()
        .unwrap()
        .contains("another launch"));
}

/// The queue launch of the instruction is open while its delivery is, even
/// when the runtime census already counts its process.
#[test]
fn a_queue_launch_in_progress_still_answers_its_instruction() {
    let project = Project::new();
    let (_, first) = project.launch_now(json!({"number": QUEUED}));
    project.edit(|prefs| {
        prefs.pending_launch_deliveries.push(
            serde_json::from_value(json!({
                "delivery_id": "launch:queued", "issue_number": QUEUED,
                "branch_name": "work/issue-41", "linked_issue_kind": "issue",
                "claim_id": "claim", "claim_owner": "host",
                "created_at": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            }))
            .unwrap(),
        );
    });
    project.observe_running(&[RUNNING, QUEUED]);
    let (_, replay) = project.launch_now(json!({"number": QUEUED}));
    assert_eq!(reservation_id(&replay), reservation_id(&first), "{replay}");
    assert_eq!(project.offers(), 0);
}

/// AC-4: two members named one after the other are both offered, each under
/// its own reservation.
#[test]
fn members_named_in_succession_are_all_offered() {
    let project = Project::new();
    let ids = [1, 2].map(|member| {
        let (_, answer) = project
            .launch_now(json!({"number": RUNNING, "agent_member_id": project.members[member]}));
        reservation_id(&answer)
    });
    assert_eq!(project.offers(), 2, "{ids:?}");
}

/// AC-5: a nominated launch nobody started gives its member back with a reason.
#[test]
fn an_unstarted_nominated_launch_ends_and_frees_its_member() {
    let project = Project::new();
    let named = json!({"number": RUNNING, "agent_member_id": project.members[2]});
    let (_, first) = project.launch_now(named.clone());
    let id = reservation_id(&first);
    let steal = |token: &str| {
        crate::agent_names::reserve_project_member_for_agent(
            &project.root,
            &project.sessions,
            token,
            Some(NEXT),
            None,
            None,
            None,
            "claude",
            Some(&project.members[2]),
        )
    };
    assert!(steal("early").is_err(), "the launch may still start");
    project.edit(|prefs| {
        prefs.launch_reservations[0].requested_at = "2026-12-02T00:00:00Z".into();
    });

    assert_eq!(project.offers(), 0);
    assert_eq!(project.materialize("late", 2), None, "it starts nobody now");
    let (code, ended) = project.launch_now(json!({"number": RUNNING, "reservation_id": id}));
    assert_eq!(code, 1, "{ended}");
    assert_eq!(ended["reservation"]["status"], "failed", "{ended}");
    assert!(ended["reservation"]["reason"]
        .as_str()
        .unwrap()
        .contains("10 minutes"));
    let (_, renewed) = project.launch_now(named);
    assert_ne!(reservation_id(&renewed), id, "{renewed}");
    project.edit(|prefs| {
        prefs.launch_reservations.pop();
    });
    steal("later").unwrap();
}
