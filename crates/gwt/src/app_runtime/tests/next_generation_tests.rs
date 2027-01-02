//! Issue #9844: an agent that carried its Issue on in a further execution
//! generation is still the same process in the same pane. Its messages, its
//! stop and its slot have to follow it (SPEC agent-interruption-lifecycle).

use super::pane_control_tests::{control_close, control_launch_config};
use super::*;
use gwt::project_runtime::test_support::{OwnerRuntimeProbe, ProjectOwnerHarness};
use gwt::scheduler::{TaskStopHow, TaskStopNext};

const ISSUE: u64 = 42;
/// Far beyond the host's own passes; only a failed fixture reaches it.
const LIMIT: Duration = Duration::from_secs(60);

struct Seat {
    root: PathBuf,
    owner: ProjectOwnerHarness,
    pane: OwnerRuntimeProbe,
}

/// One agent the queue started, alive in its own pane, whose slot counts.
fn seat(temp: &Path) -> Seat {
    seat_of(temp, &["pane-contract-fixture"], waits_for_a_line)
}

/// The agent does the one line it is told, such as `exit 1`.
fn waits_for_a_line(config: &mut gwt_agent::LaunchConfig) {
    *config.args.last_mut().unwrap() = if cfg!(windows) {
        "$line = [Console]::ReadLine(); Invoke-Expression $line".into()
    } else {
        "stty -echo; IFS= read -r line; eval \"$line\"".into()
    };
}

fn seat_of(
    temp: &Path,
    tools: &[&str],
    configure: impl FnOnce(&mut gwt_agent::LaunchConfig),
) -> Seat {
    let (root, owner, delivery) = owner_monitor_fixture(temp, ISSUE, true, tools);
    let mut config = control_launch_config(&root, ISSUE);
    configure(&mut config);
    let pane = owner_monitor_launch_with_config(&root, &owner, ISSUE, "agent", delivery, config);
    let seat = Seat { root, owner, pane };
    seat.wait_for("the running agent takes its slot", |seat| {
        seat.census() == 1
    });
    seat
}

impl Seat {
    fn prefs(&self) -> gwt::SchedulerPrefs {
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&self.root)).unwrap()
    }

    /// The live agent processes the host itself counts for the Issue.
    fn census(&self) -> usize {
        self.prefs()
            .monitor_runtime_counts
            .values()
            .filter_map(|census| census.counts.get(&ISSUE))
            .sum()
    }

    fn session(&self) -> gwt_agent::Session {
        let id = &self.pane.session.as_ref().unwrap().id;
        gwt_agent::Session::load(&gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml")))
            .unwrap()
    }

    fn generation(&self) -> String {
        self.session()
            .execution_binding
            .expect("the agent works in an execution generation")
            .identity
            .generation_id
    }

    /// The agent completes its generation and carries the Issue on in the next
    /// one through the real authenticated request, without a new process.
    fn carry_on(&self) {
        let before = self.generation();
        self.settle(gwt::cli::execution_state::ExecutionSettlement::Completed);
        let (status, body) = owner_fixture_block_on(self.pane.execution_continue(
            &gwt::AgentExecutionContinuationRequest {
                schema_version: gwt::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
                operation_id: uuid::Uuid::new_v4().to_string(),
                readiness_nonce: None,
            },
        ))
        .unwrap();
        assert!(status.is_success(), "{status} {body}");
        assert_ne!(self.generation(), before, "the Session moved on: {body}");
        assert!(self.alive(), "the same process goes on");
    }

    fn types(&self, line: &str) {
        owner_fixture_block_on(self.owner.command(
            gwt::project_runtime::events::OwnerCommand::Input {
                id: self.pane.id.clone(),
                incarnation: self.pane.incarnation,
                data: format!("{line}\r\n").into_bytes(),
            },
        ))
        .unwrap();
    }

    /// The agent runs `line` and its window closes behind it.
    fn does(&self, line: &str) {
        let mut events = self.owner.subscribe();
        self.types(line);
        self.wait_closed(&mut events, line);
    }

    fn wait_closed(
        &self,
        events: &mut tokio::sync::broadcast::Receiver<gwt::project_runtime::events::OwnerEvent>,
        what: &str,
    ) {
        let closed = owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bounds the real process exit and its close; the Closed receipt establishes completion.
            tokio::time::timeout(LIMIT, async {
                loop {
                    if let gwt::project_runtime::events::OwnerEvent::Closed { id, error, .. } =
                        events.recv().await.unwrap()
                    {
                        if id == self.pane.id {
                            break error;
                        }
                    }
                }
            })
            .await
        });
        assert!(matches!(closed, Ok(None)), "`{what}`: {closed:?}");
    }

    fn settle(&self, settlement: gwt::cli::execution_state::ExecutionSettlement) {
        let session = self.session();
        gwt::cli::execution_state::settle(&session.worktree_path, &session.id, settlement).unwrap();
    }

    fn alive(&self) -> bool {
        self.pane.pty.try_wait().unwrap().is_none()
    }

    fn wait_for(&self, what: &str, done: impl Fn(&Self) -> bool) {
        // test-hygiene: allow-wall-clock-deadline Bounds a real owner whose background pass has to act; the outcome itself is asserted.
        let deadline = std::time::Instant::now() + LIMIT;
        while !done(self) {
            // test-hygiene: allow-wall-clock-deadline Elapsed time only caps a failed fixture.
            assert!(std::time::Instant::now() < deadline, "{what}");
            let _ = owner_fixture_block_on(
                self.owner
                    .command(gwt::project_runtime::events::OwnerCommand::Health),
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Slot, agent mark and window agree that nothing runs for the Issue.
    fn assert_put_away(&self, ending: &str) {
        self.wait_for(&format!("{ending}: the slot is free"), |seat| {
            seat.census() == 0
                && owner_monitor_read(&seat.root, ISSUE)
                    .status_view()
                    .active_count
                    == 0
        });
        assert!(!self.alive(), "{ending}: the process has ended");
        let prefs = self.prefs();
        assert!(prefs.launched_issues.is_empty(), "{ending}: {prefs:?}");
        assert!(
            !matches!(
                self.session().status,
                gwt_agent::AgentStatus::Running | gwt_agent::AgentStatus::WaitingInput
            ),
            "{ending}: the agent is not marked as working"
        );
        let snapshot = self.owner.monitor_snapshot().unwrap();
        assert!(
            snapshot.iter().all(
                |snapshot| snapshot
                    .windows
                    .iter()
                    .all(|window| window.window_id != self.pane.id
                        || matches!(
                            window.status,
                            gwt::WindowState::Stopped
                                | gwt::WindowState::Error
                                | gwt::WindowState::Interrupted
                        ))
            ),
            "{ending}: no window shows a live agent: {snapshot:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_message_of_the_pm_reaches_the_agent_that_carried_on() {
    use super::pane_control_tests::{control_owner_launch, control_register_pm};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let heard = temp.path().join("heard");
    // A tool the PM can talk to, which keeps what it hears.
    let tool = temp.path().join("listening-codex");
    fs::write(
        &tool,
        format!(
            "#!/bin/sh\ncase \"$*\" in *--version*) printf '1.2.3\\n'; exit 0;; *'features list'*) exit 0;; esac\nstty -echo -icanon -isig; exec cat >'{}'\n",
            heard.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let seat = seat_of(temp.path(), &["codex", "pane-contract-fixture"], |config| {
        let place = config.clone();
        let worktree = place.working_dir.unwrap();
        let branch = format!("work/issue-{ISSUE}");
        run_git(&worktree, &["branch", "-m", &branch]);
        *config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(worktree)
            .branch(branch)
            .base_branch(place.base_branch.unwrap())
            .build();
        config.linked_issue_number = place.linked_issue_number;
        config.explicit_follow_up = true;
        config.command = tool.display().to_string();
    });
    owner_runtime_status_event(&seat.owner, &seat.pane, "Working", "SessionStart");
    let pm = control_owner_launch(&seat.owner, "pm", control_launch_config(&seat.root, 43));
    control_register_pm(&seat.root, &pm);
    seat.carry_on();
    let client = owner_fixture_block_on(seat.owner.agent_client("next-generation-pm")).unwrap();
    let (responder, result, _cancellation) =
        AgentPmSendResponder::channel_with_acceptance_window(Duration::from_secs(2));
    client.enqueue(
        pm.grant.as_ref().unwrap().clone(),
        AgentFrontendRequest::PmSendInput {
            operation_id: uuid::Uuid::new_v4().to_string(),
            window_id: seat.pane.id.clone(),
            text: "check the phone layout too\r".into(),
            responder: Some(responder),
        },
    );
    let answer = result.blocking_recv().unwrap();
    assert!(
        matches!(&answer, BackendEvent::PmMessageSendResult { status, .. } if status != "failed"),
        "{answer:?}"
    );
    seat.wait_for("the agent hears the PM", |_| {
        fs::read_to_string(&heard).is_ok_and(|heard| heard.contains("check the phone layout too"))
    });
    control_close(&seat.owner, &seat.pane);
    seat.assert_put_away("closed");
    control_close(&seat.owner, &pm);
}

#[test]
fn a_person_still_types_to_and_closes_the_agent_that_carried_on() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let seat = seat(temp.path());
    seat.carry_on();
    seat.types("sleep 1000");
    assert!(seat.alive());
    control_close(&seat.owner, &seat.pane);
    seat.assert_put_away("closed");
}

#[test]
fn a_stop_ends_the_agent_that_carried_on() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let seat = seat(temp.path());
    seat.carry_on();
    assert_eq!(
        gwt::cli::stop_task_launch(
            &seat.root,
            ISSUE,
            TaskStopHow::Now,
            TaskStopNext::Hold,
            Some("wrong plan"),
        ),
        Ok(true)
    );
    seat.assert_put_away("stopped");
}

/// The stop means this process, whichever generation it works in by the time
/// its host gets to it.
#[test]
fn a_stop_asked_just_before_still_ends_the_agent_that_carried_on() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let seat = seat(temp.path());
    let pause = owner_fixture_block_on(seat.owner.pause_runtime_reconciliation()).unwrap();
    assert_eq!(
        gwt::cli::stop_task_launch(
            &seat.root,
            ISSUE,
            TaskStopHow::Now,
            TaskStopNext::QueueFront,
            None,
        ),
        Ok(true)
    );
    seat.carry_on();
    drop(pause);
    seat.assert_put_away("stopped before it carried on");
}

/// The record of the process can be busy at the very moment of the move. The
/// agent goes on all the same, and its owner catches up by itself.
#[test]
fn an_owner_that_missed_the_move_catches_up() {
    for closes_at_once in [true, false] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let seat = seat(temp.path());
        let record =
            gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &seat.session().id);
        let follows = || {
            gwt_agent::SessionRuntimeState::load(&record)
                .unwrap()
                .execution_identity
                == gwt_agent::SessionExecutionIdentity::from_session(&seat.session()).unwrap()
        };
        assert!(follows());
        let busy = gwt_agent::session::runtime_writer_lease(&record).unwrap();
        seat.carry_on();
        assert!(!follows(), "the busy record still names the old generation");
        drop(busy);
        if !closes_at_once {
            seat.wait_for("the owner tries again", |_| follows());
            seat.types("sleep 1000");
        }
        control_close(&seat.owner, &seat.pane);
        seat.assert_put_away("closed after a missed move");
    }
}

/// The PM's own command, as a shell outside every agent would run it.
fn failover(root: &Path, delivery_id: Option<&str>) -> serde_json::Value {
    let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let mut env = gwt::cli::TestEnv::new(root.to_path_buf());
    let code = gwt::cli::dispatch_json_input(
        &mut env,
        "gwtd",
        &serde_json::json!({
            "schema_version": 1,
            "operation": "scheduler.failover",
            "params": {
                "project_root": root,
                "number": ISSUE,
                "reason": "the provider is at its limit",
                "delivery_id": delivery_id,
            },
        })
        .to_string(),
    );
    let answer = String::from_utf8_lossy(&env.stdout).into_owned();
    assert_eq!(code, 0, "{answer}");
    let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    let answer: serde_json::Value =
        serde_json::from_str(answer["output"].as_str().unwrap()).unwrap();
    assert_eq!(answer["status"], "restarting", "{answer}");
    answer
}

#[test]
fn a_failover_ends_the_agent_that_carried_on() {
    // An agent that completed its work and rests still takes the slot.
    for carried_on in [true, false] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let seat = seat(temp.path());
        if carried_on {
            seat.carry_on();
        } else {
            seat.settle(gwt::cli::execution_state::ExecutionSettlement::Completed);
        }
        assert_eq!(failover(&seat.root, None)["runtime_stop"], "requested");
        seat.assert_put_away("failed over");
        let monitor = owner_monitor_read(&seat.root, ISSUE);
        assert_eq!(
            monitor.inbox_item(ISSUE).unwrap().state,
            gwt::MonitorInboxState::Queued,
            "the Issue can start again"
        );
    }
}

/// The Issue is taken back while its agent is still being started. The launch
/// notices by itself, so nothing that it started keeps the slot.
#[test]
fn a_failover_during_a_launch_leaves_no_process_behind() {
    use gwt::project_runtime::{
        events::OwnerCommand, launch_payload::OwnerLaunchMetadata, test_support::OwnerLaunchStage,
    };
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (root, owner, delivery) =
        owner_monitor_fixture(temp.path(), ISSUE, true, &["pane-contract-fixture"]);
    let mut config = control_launch_config(&root, ISSUE);
    waits_for_a_line(&mut config);
    config.launch_route = gwt_agent::LaunchRoute::Autonomous;
    let mut feedback = scheduler_feedback(ISSUE);
    feedback.scheduler_delivery_id = delivery.clone();
    feedback.scheduler_project_root = Some(root.clone());
    feedback.scheduler_session_mode = Some(config.session_mode);
    let id = owner.pane_id("agent");
    let command = OwnerCommand::LaunchAgent {
        id: id.clone(),
        operation_id: format!("monitor-fixture-{}", uuid::Uuid::new_v4()),
        tab_id: id.split_once("::").unwrap().0.into(),
        config: Box::new(config),
        metadata: Box::new(OwnerLaunchMetadata {
            launch_feedback_context: Some(feedback),
            ..Default::default()
        }),
        cols: 80,
        rows: 24,
    };
    let checkpoint = owner_fixture_block_on(
        owner.pause_next_agent_launch_at(OwnerLaunchStage::MaterializedBeforeInstall),
    )
    .unwrap();
    let client = owner.client();
    let home = temp.path().to_path_buf();
    let launch = thread::spawn(move || {
        let _home = ScopedGwtHome::set(home);
        owner_fixture_block_on(client.command(command))
    });
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Hang guard for the actual materialization checkpoint.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, checkpoint.wait())
            .await
            .unwrap()
    });
    let answer = failover(&root, delivery.as_deref());
    assert_eq!(answer["runtime_stop"], "not_requested", "{answer}");
    checkpoint.release();
    let pane = launch.join().unwrap().ok().map(|receipt| {
        let incarnation = receipt["incarnation"].as_u64().unwrap();
        owner_fixture_block_on(owner.probe(&id, incarnation)).unwrap()
    });
    // test-hygiene: allow-wall-clock-deadline Bounds a real owner that has to end the process by itself; the outcome itself is asserted.
    let deadline = std::time::Instant::now() + LIMIT;
    while pane
        .as_ref()
        .is_some_and(|pane| pane.pty.try_wait().unwrap().is_none())
    {
        // test-hygiene: allow-wall-clock-deadline Elapsed time only caps a failed fixture.
        let late = std::time::Instant::now() >= deadline;
        assert!(!late, "the agent of a launch that was taken back goes on");
        std::thread::sleep(Duration::from_millis(100));
    }
    let monitor = owner_monitor_read(&root, ISSUE);
    assert_eq!(monitor.status_view().active_count, 0);
    assert!(!monitor.launch_identity(ISSUE).active);
    assert_eq!(
        monitor.inbox_item(ISSUE).unwrap().state,
        gwt::MonitorInboxState::Queued
    );
}

/// AC-3: however an agent ends, its slot, its mark and its window are put away
/// together, in its first generation as well as after it carried on.
#[test]
fn every_ending_puts_away_the_slot_the_agent_and_the_window() {
    use gwt::cli::execution_state::ExecutionSettlement;
    type Ending = (&'static str, fn(&Seat));
    let endings: [Ending; 5] = [
        ("completed", |seat| {
            seat.settle(ExecutionSettlement::Completed);
            seat.does("exit 0");
        }),
        ("failed", |seat| seat.does("exit 1")),
        ("interrupted", |seat| {
            owner_runtime_status_event(&seat.owner, &seat.pane, "Working", "UserPromptSubmit");
            seat.does("exit 0");
        }),
        ("killed", |seat| {
            seat.does(if cfg!(windows) {
                "Stop-Process -Force -Id $PID"
            } else {
                "kill -9 $$"
            })
        }),
        ("closed", |seat| control_close(&seat.owner, &seat.pane)),
    ];
    for (ending, end) in endings {
        for carried_on in [false, true] {
            let name = format!("{ending}, carried on: {carried_on}");
            let temp = tempdir().unwrap();
            let _home = ScopedGwtHome::set(temp.path());
            let seat = seat(temp.path());
            if carried_on {
                seat.carry_on();
            }
            end(&seat);
            seat.assert_put_away(&name);
        }
    }
}
