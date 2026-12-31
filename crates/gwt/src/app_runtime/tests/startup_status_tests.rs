use super::*;
#[cfg(unix)]
#[test]
fn codex_capacity_resume_uses_the_existing_owner_deadline_loop() {
    let owner = include_str!("../../project_runtime/owner.rs");
    let owner_loop = owner
        .split("fn run(mut self, receiver: mpsc::Receiver<OwnerMessage>)")
        .nth(1)
        .unwrap()
        .split("match message {")
        .next()
        .unwrap();
    assert!(owner_loop.contains("self.tick_runtime_policies(std::time::Instant::now())"));
    assert!(owner_loop.contains(".chain(self.next_policy_deadline())"));
    assert!(owner_loop.contains(".recv_timeout(deadline.saturating_duration_since"));
}

#[cfg(unix)]
fn policy_owner_config(
    temp: &Path,
    project: &Path,
    provider: gwt_agent::AgentId,
    issue: u64,
) -> gwt_agent::LaunchConfig {
    let selected = super::pane_control_tests::control_launch_config(project, issue);
    let mut config = gwt_agent::AgentLaunchBuilder::new(provider)
        .working_dir(selected.working_dir.unwrap())
        .branch(selected.branch.unwrap())
        .base_branch(selected.base_branch.unwrap())
        .build();
    config.command = temp.join("policy-provider").display().to_string();
    if config.agent_id == gwt_agent::AgentId::Codex {
        let codex_home = temp.join(".codex");
        fs::create_dir_all(&codex_home).unwrap();
        config
            .env_vars
            .insert("CODEX_HOME".into(), codex_home.display().to_string());
    }
    config.linked_issue_number = Some(issue);
    config.explicit_follow_up = true;
    config.launch_route = gwt_agent::LaunchRoute::Autonomous;
    config
}

#[cfg(unix)]
fn policy_owner_fixture(
    temp: &Path,
    provider: gwt_agent::AgentId,
    script: &str,
) -> (
    gwt::project_runtime::test_support::ProjectOwnerHarness,
    gwt::project_runtime::test_support::OwnerRuntimeProbe,
) {
    use std::os::unix::fs::PermissionsExt;
    let project = temp.join("project");
    fs::create_dir_all(&project).unwrap();
    init_repo_with_initial_commit(&project);
    seed_owner_fixture_roster(&project, 8);
    configure_owner_fixture_tools(&project, &[provider.command()]);
    gwt::mutate_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&project),
        |prefs| {
            prefs.enabled = true;
            prefs.autonomous_mode = true;
        },
    )
    .unwrap();
    let runner = temp.join("policy-provider");
    fs::write(&runner, format!("#!/bin/sh\ncase \"$*\" in *--version*) printf '1.2.3\\n'; exit 0;; *'features list'*) exit 0;; esac\n{script}\n")).unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
    let config = policy_owner_config(temp, &project, provider, 42);
    let owner = owner_fixture_block_on(
        gwt::project_runtime::test_support::ProjectOwnerHarness::start(&project),
    )
    .unwrap();
    let pane = super::pane_control_tests::control_owner_launch(&owner, "policy", config);
    (owner, pane)
}

fn policy_owner_hook(
    owner: &gwt::project_runtime::test_support::ProjectOwnerHarness,
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    source: &str,
    status: &str,
) {
    let session = pane.session.as_ref().unwrap();
    let event = runtime_hook_state_for_event(status, source, &session.id);
    policy_owner_event(owner, pane, event);
}

/// The report Claude Code sends when an error ended a turn.
#[cfg(unix)]
fn policy_owner_turn_failure(
    owner: &gwt::project_runtime::test_support::ProjectOwnerHarness,
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    cause: &str,
    said: &str,
) -> gwt::project_runtime::test_support::OwnerRuntimeProbe {
    policy_owner_tell(owner, pane, &policy_owner_failure_event(pane, cause, said));
    owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap()
}

#[cfg(unix)]
fn policy_owner_failure_event(
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    cause: &str,
    said: &str,
) -> gwt::RuntimeHookEvent {
    let session = pane.session.as_ref().unwrap();
    let mut event = runtime_hook_state_for_event("running", "StopFailure", &session.id);
    event.kind = gwt::RuntimeHookEventKind::Forward;
    event.status = None;
    event.turn_failure = Some(Box::new(gwt::daemon_runtime::HookTurnFailure {
        cause: cause.into(),
        said: Some(said.into()),
    }));
    policy_owner_event_now(pane, event)
}

fn policy_owner_event(
    owner: &gwt::project_runtime::test_support::ProjectOwnerHarness,
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    event: gwt::RuntimeHookEvent,
) {
    policy_owner_tell(owner, pane, &policy_owner_event_now(pane, event));
}

fn policy_owner_event_now(
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    mut event: gwt::RuntimeHookEvent,
) -> gwt::RuntimeHookEvent {
    let session = pane.session.as_ref().unwrap();
    event.project_root = session
        .project_state_root
        .as_ref()
        .map(|root| root.display().to_string());
    event.branch = Some(session.branch.clone());
    event.agent_session_id = None;
    event.occurred_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    event
}

fn policy_owner_tell(
    owner: &gwt::project_runtime::test_support::ProjectOwnerHarness,
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    event: &gwt::RuntimeHookEvent,
) {
    owner_fixture_block_on(async {
        assert_eq!(
            pane.runtime_hook(event).await.unwrap(),
            reqwest::StatusCode::NO_CONTENT,
        );
        owner
            .command(gwt::project_runtime::events::OwnerCommand::Health)
            .await
            .unwrap();
    });
}

fn startup_policy_runtime(temp: &Path, provider: gwt_agent::AgentId) -> (AppRuntime, String) {
    let repo = temp.join("startup-policy-project");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Policy", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp, vec![tab], Some("tab-1"));
    let config = gwt_agent::AgentLaunchBuilder::new(provider)
        .branch("work/startup-policy")
        .build();
    let id = spawn_owner_codex_fixture(&mut runtime, "tab-1", config, None);
    let owner = project_owner_fixture(&mut runtime, &id);
    let pane = owner_runtime_probe(&runtime, &id);
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline The actual provider marker orders policy screen replacement after its startup output.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let snapshot = owner
                    .command(gwt::project_runtime::events::OwnerCommand::Snapshot {
                        id: pane.id.clone(),
                        incarnation: pane.incarnation,
                    })
                    .await
                    .unwrap();
                if snapshot["screen"]
                    .as_str()
                    .is_some_and(|screen| screen.contains("GWT_PM_FIXTURE_READY"))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual native policy provider startup");
    });
    (runtime, id)
}

#[cfg(unix)]
fn policy_owner_screen(
    owner: &gwt::project_runtime::test_support::ProjectOwnerHarness,
    pane: &gwt::project_runtime::test_support::OwnerRuntimeProbe,
    screen: &str,
) -> gwt::project_runtime::test_support::OwnerRuntimeProbe {
    pane.pane
        .lock()
        .unwrap()
        .process_bytes(format!("\x1b[2J\x1b[H{screen}").as_bytes());
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        gwt_core::timestamp::UtcTimestamp::now(),
        Instant::now(),
    ))
    .unwrap();
    owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap()
}

#[cfg(unix)]
fn capacity_resume_fixture(
    temp: &Path,
) -> (
    gwt::project_runtime::test_support::ProjectOwnerHarness,
    gwt::project_runtime::test_support::OwnerRuntimeProbe,
    tokio::sync::broadcast::Receiver<gwt::project_runtime::events::OwnerEvent>,
) {
    let (owner, pane) = policy_owner_fixture(
        temp,
        gwt_agent::AgentId::Codex,
        "stty -echo; while IFS= read -r line; do printf 'GWT_INPUT:%s\\n' \"$line\"; done",
    );
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    let output = owner.subscribe();
    (owner, pane, output)
}

#[cfg(unix)]
fn capacity_worker_observed(
    worker: &gwt::project_runtime::test_support::OwnerPolicyRetryPauseGuard,
    finished: bool,
) {
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound arrival/completion of the real queued owner worker; its checkpoint establishes order, not elapsed time.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            if finished {
                worker.finished().await;
            } else {
                worker.wait().await;
            }
        })
        .await
        .expect("actual capacity worker reaches its captured checkpoint");
    });
}

#[cfg(unix)]
fn capacity_output_through(
    output: &mut tokio::sync::broadcast::Receiver<gwt::project_runtime::events::OwnerEvent>,
    marker: &str,
) -> String {
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound actual owner output IPC from the physical provider child; policy timing uses the existing injected clock.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            let mut observed = String::new();
            while !observed.contains(marker) {
                if let gwt::project_runtime::events::OwnerEvent::Output { data, .. } =
                    output.recv().await.unwrap()
                {
                    observed.push_str(&String::from_utf8_lossy(&data));
                }
            }
            observed
        })
        .await
        .expect("actual provider output must reach the marker")
    })
}

#[cfg(unix)]
#[test]
fn codex_capacity_resume_submits_once_after_a_quiet_minute() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (owner, pane, mut output) = capacity_resume_fixture(temp.path());
    let screen = "■ Selected model is at capacity. Please try again later.\n› ";
    let current = policy_owner_screen(&owner, &pane, screen);
    let due = current.capacity_resume.unwrap().due.unwrap();
    // decision-queue FR-019: the window says that nobody has to answer.
    let goes_on = || {
        let probe = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
        assert_eq!(probe.status, WindowProcessStatus::Waiting);
        let detail = probe.detail.unwrap();
        assert!(detail.contains("Selected model is at capacity"), "{detail}");
        detail.ends_with(gwt::pm_hold::GOES_ON_BY_ITSELF)
    };
    assert!(goes_on());
    policy_owner_hook(&owner, &pane, "Stop", "waiting");
    assert_eq!(
        owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation))
            .unwrap()
            .status,
        WindowProcessStatus::Waiting
    );
    owner_fixture_block_on(owner.tick_runtime_policy(due - Duration::from_secs(1))).unwrap();
    assert!(
        !owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation))
            .unwrap()
            .capacity_resume
            .unwrap()
            .attempted
    );
    let worker =
        owner_fixture_block_on(owner.pause_next_capacity_retry(&pane.id, pane.incarnation))
            .unwrap();
    owner_fixture_block_on(owner.tick_runtime_policy(due)).unwrap();
    capacity_worker_observed(&worker, false);
    assert!(
        owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation))
            .unwrap()
            .capacity_resume
            .unwrap()
            .attempted,
        "one actual bounded retry worker was queued"
    );
    worker.release();
    capacity_worker_observed(&worker, true);
    let observed = capacity_output_through(&mut output, "verification gates still apply.\r\n");
    assert!(observed.contains("[gwt]"), "{observed}");
    policy_owner_screen(&owner, &pane, "Working again\n› ");
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    policy_owner_screen(&owner, &pane, screen);
    assert!(!goes_on(), "it failed once more");
    owner_fixture_block_on(owner.tick_runtime_policy(due + Duration::from_secs(120))).unwrap();
    let retried = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation))
        .unwrap()
        .capacity_resume
        .unwrap();
    assert!(
        retried.attempted && retried.due.is_none(),
        "the same actual Session must not retry twice"
    );
    pane.pty.write_input(b"GWT_INPUT_BARRIER\r").unwrap();
    assert!(!capacity_output_through(&mut output, "GWT_INPUT_BARRIER").contains("[gwt]"));
    super::pane_control_tests::control_close(&owner, &pane);
}

/// skill-system-and-hooks FR-237: Claude Code names what ended the turn. What
/// passes by itself is tried once more for each failure; the rest waits.
#[cfg(unix)]
#[test]
fn a_claude_turn_that_an_error_ended_goes_on_once_when_the_error_passes() {
    use gwt::pm_hold::GOES_ON_BY_ITSELF;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (owner, pane) = policy_owner_fixture(
        temp.path(),
        gwt_agent::AgentId::ClaudeCode,
        "stty -echo; while IFS= read -r line; do printf 'GWT_INPUT:%s\\n' \"$line\"; done",
    );
    let mut output = owner.subscribe();
    let overloaded = "API Error: 529 Overloaded. This is a server-side issue.";
    let probe = || owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
    // What the PM hears of the last status.
    let mut statuses = owner.subscribe();
    let mut told = || {
        let mut last = None;
        while let Ok(event) = statuses.try_recv() {
            if let gwt::project_runtime::events::OwnerEvent::Status { stopped_by, .. } = event {
                last = Some(stopped_by);
            }
        }
        last.expect("a status was published")
    };

    // A person has to act on this one, and gwt says which.
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    let billing = policy_owner_turn_failure(&owner, &pane, "billing_error", "Payment required");
    assert_eq!(billing.status, WindowProcessStatus::Waiting);
    let error = billing.policy.api_error.unwrap();
    assert!(!error.transient && error.summary == "Payment required");
    assert!(billing.capacity_resume.unwrap().due.is_none());
    assert!(!billing.detail.unwrap().ends_with(GOES_ON_BY_ITSELF));
    assert_eq!(told().as_deref(), Some("Payment required"));

    // A limit is no news for the PM, also while its time is not drawn yet
    // (agent-interruption-lifecycle FR-090).
    policy_owner_hook(&owner, &pane, "UserPromptSubmit", "running");
    let limit = "You've hit your weekly limit";
    let limited = policy_owner_turn_failure(&owner, &pane, "rate_limit", limit);
    assert!(limited.policy.quota_candidate_due.is_some());
    assert_eq!(told(), None);

    // The next turn ends on one that passes, already painted when it is told.
    policy_owner_hook(&owner, &pane, "UserPromptSubmit", "running");
    assert_eq!(probe().status, WindowProcessStatus::Running);
    policy_owner_screen(&owner, &pane, &format!("● {overloaded}\n› "));
    assert!(probe().capacity_resume.unwrap().due.is_none(), "not told");
    let failure = policy_owner_failure_event(&pane, "server_error", overloaded);
    policy_owner_tell(&owner, &pane, &failure);
    let failed = probe();
    assert_eq!(failed.status, WindowProcessStatus::Waiting);
    let due = failed.capacity_resume.unwrap().due.expect("one try is due");
    // Its hook got no answer in time, so the same news comes once more.
    policy_owner_tell(&owner, &pane, &failure);
    assert_eq!(probe().capacity_resume.unwrap().due, Some(due));
    assert_eq!(told(), None, "gwt answers it first");
    owner_fixture_block_on(owner.tick_runtime_policy(due)).unwrap();
    let observed = capacity_output_through(&mut output, "verification gates still apply.\r\n");
    assert!(observed.contains("[gwt] Automated retry"), "{observed}");
    assert!(probe().detail.unwrap().ends_with(GOES_ON_BY_ITSELF));
    // It did not answer, so it waits for someone after all.
    owner_fixture_block_on(owner.tick_runtime_policy(due + Duration::from_secs(61))).unwrap();
    assert!(!probe().detail.unwrap().ends_with(GOES_ON_BY_ITSELF));
    assert!(told().unwrap().contains("Overloaded"));

    // It failed again: gwt does not go round in circles.
    policy_owner_hook(&owner, &pane, "UserPromptSubmit", "running");
    policy_owner_tell(&owner, &pane, &failure);
    assert_eq!(probe().status, WindowProcessStatus::Running, "old news");
    let again = policy_owner_turn_failure(&owner, &pane, "server_error", overloaded);
    assert_eq!(again.status, WindowProcessStatus::Waiting);
    let resume = again.capacity_resume.unwrap();
    assert!(resume.attempted && resume.due.is_none());
    assert!(told().unwrap().contains("Overloaded"), "now it is news");

    // A turn came to its end, so the next failure is another one.
    policy_owner_hook(&owner, &pane, "Stop", "idle");
    policy_owner_hook(&owner, &pane, "UserPromptSubmit", "running");
    let later = policy_owner_turn_failure(&owner, &pane, "server_error", overloaded);
    assert!(later.capacity_resume.unwrap().due.is_some());
    assert!(later.detail.unwrap().ends_with(GOES_ON_BY_ITSELF));

    // Someone cut the turn off meanwhile, and says how it goes on.
    policy_owner_hook(&owner, &pane, "Interrupt", "idle");
    assert!(probe().capacity_resume.unwrap().due.is_none());
    assert!(told().unwrap().contains("someone interrupted its turn"));
    policy_owner_screen(&owner, &pane, "› ");
    assert_eq!(probe().status, WindowProcessStatus::Idle);

    let at = |time: &str, event: &gwt::RuntimeHookEvent| {
        let mut event = event.clone();
        event.occurred_at = format!("2026-12-29T00:{time}Z");
        policy_owner_tell(&owner, &pane, &event);
        probe().status
    };
    let session = &pane.session.as_ref().unwrap().id;
    let works = runtime_hook_state_for_event("running", "PreToolUse", session);
    let works = policy_owner_event_now(&pane, works);
    // The clock of the PC was set back. What comes now is news all the same.
    assert_eq!(at("10:00", &works), WindowProcessStatus::Running);
    assert_eq!(at("05:03", &works), WindowProcessStatus::Running);
    assert_eq!(at("05:04.200", &failure), WindowProcessStatus::Waiting);
    // It went on within that second, and the same news comes once more.
    assert_eq!(at("05:04", &works), WindowProcessStatus::Running);
    assert_eq!(at("05:04.200", &failure), WindowProcessStatus::Running);
    super::pane_control_tests::control_close(&owner, &pane);
}

#[cfg(unix)]
#[test]
fn codex_capacity_resume_rechecks_activity_and_session_authority_after_worker_queueing() {
    for changed in [
        "submitted input",
        "recovery hook",
        "approval hook",
        "different API error",
        "settled execution",
        "replaced Session",
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (owner, pane, mut output) = capacity_resume_fixture(temp.path());
        let due = policy_owner_screen(&owner, &pane, "■ Selected model is at capacity")
            .capacity_resume
            .unwrap()
            .due
            .unwrap();
        let worker =
            owner_fixture_block_on(owner.pause_next_capacity_retry(&pane.id, pane.incarnation))
                .unwrap();
        owner_fixture_block_on(owner.tick_runtime_policy(due)).unwrap();
        capacity_worker_observed(&worker, false);
        let mut successor = None;
        match changed {
            "submitted input" => {
                pane.pty.write_input(b"human turn\r").unwrap();
                assert!(!pane.pty.has_unsent_user_input());
            }
            "recovery hook" => policy_owner_hook(&owner, &pane, "PreToolUse", "running"),
            "approval hook" => policy_owner_hook(&owner, &pane, "PermissionRequest", "waiting"),
            "different API error" => {
                let current = policy_owner_screen(&owner, &pane, "API Error: 401 Unauthorized");
                assert_eq!(current.policy.api_error.unwrap().http_status, Some(401));
            }
            "settled execution" => {
                gwt::cli::execution_state::settle(
                    &pane.session.as_ref().unwrap().worktree_path,
                    &pane.session.as_ref().unwrap().id,
                    gwt::cli::execution_state::ExecutionSettlement::Completed,
                )
                .unwrap();
            }
            "replaced Session" => {
                super::pane_control_tests::control_close(&owner, &pane);
                successor = Some(super::pane_control_tests::control_owner_launch(
                    &owner,
                    "policy",
                    policy_owner_config(
                        temp.path(),
                        &temp.path().join("project"),
                        gwt_agent::AgentId::Codex,
                        43,
                    ),
                ));
            }
            _ => unreachable!(),
        }
        worker.release();
        capacity_worker_observed(&worker, true);
        let current = successor.as_ref().unwrap_or(&pane);
        current.pty.write_input(b"GWT_INPUT_BARRIER\r").unwrap();
        if successor.is_some() {
            assert!(
                owner_fixture_block_on(owner.probe(&current.id, current.incarnation))
                    .unwrap()
                    .capacity_resume
                    .is_none()
            );
        }
        let observed = capacity_output_through(&mut output, "GWT_INPUT_BARRIER");
        assert!(!observed.contains("[gwt]"), "{changed}: {observed}");
        super::pane_control_tests::control_close(&owner, current);
    }
}

#[cfg(unix)]
#[test]
fn codex_capacity_resume_rejects_a_replaced_session_before_its_due_tick() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (owner, pane, mut output) = capacity_resume_fixture(temp.path());
    let due = policy_owner_screen(&owner, &pane, "■ Selected model is at capacity")
        .capacity_resume
        .unwrap()
        .due
        .unwrap();
    super::pane_control_tests::control_close(&owner, &pane);
    let successor = super::pane_control_tests::control_owner_launch(
        &owner,
        "policy",
        policy_owner_config(
            temp.path(),
            &temp.path().join("project"),
            gwt_agent::AgentId::Codex,
            43,
        ),
    );
    owner_fixture_block_on(owner.tick_runtime_policy(due)).unwrap();
    assert!(
        owner_fixture_block_on(owner.probe(&successor.id, successor.incarnation))
            .unwrap()
            .capacity_resume
            .is_none(),
        "a replacement actual Session must not inherit the old retry"
    );
    assert_ne!(
        successor.session.as_ref().unwrap().id,
        pane.session.as_ref().unwrap().id
    );
    successor.pty.write_input(b"GWT_INPUT_BARRIER\r").unwrap();
    assert!(!capacity_output_through(&mut output, "GWT_INPUT_BARRIER").contains("[gwt]"));
    super::pane_control_tests::control_close(&owner, &successor);
}

/// Issue #4584 AC-1/AC-4: the regression this Issue exists for. A turn ended
/// on a provider API error and the pane kept reporting `running`.
///
/// Unlike the quota path there is no settle window. A quota hold releases the
/// Monitor's slot, so a false positive throws away a live launch and has to be
/// paid for with a wait. This changes only what the pane reports, and the
/// detector re-runs on every output chunk — so a pane that is genuinely still
/// working clears itself on its very next write. The state can only persist
/// when output has actually stopped, which is the condition being reported.
#[test]
fn a_provider_api_error_stops_the_pane_reading_as_running() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running),
        "precondition: the pane reads as working before the error"
    );

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    assert_ne!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running),
        "a pane whose turn died on an API error must not read as working"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting),
        "it is waiting for something from outside, like a quota-blocked pane"
    );
}

/// AC-2: the reason has to travel with the state, or the reader is back to
/// opening panes one at a time — which is what cost the twenty minutes.
#[test]
fn the_api_error_hold_carries_the_status_and_the_message() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    let hold = runtime
        .provider_api_error_holds
        .get(&window_id)
        .expect("the hold records what stopped the pane");
    assert_eq!(hold.http_status, Some(529));
    assert!(hold.summary.contains("Overloaded"));

    let detail = runtime
        .window_details
        .get(&window_id)
        .expect("the pane must say why it is waiting");
    assert!(
        detail.contains("529"),
        "detail carries the status: {detail}"
    );
    assert!(
        detail.contains("Overloaded"),
        "detail carries the message: {detail}"
    );
}

/// The self-clearing property the design leans on. Without it a pane that
/// recovered would stay mislabelled — the same defect pointing the other way.
#[test]
fn resumed_output_releases_the_api_error_hold() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting)
    );

    let _ = runtime.observe_provider_api_error(
        &window_id,
        Some("⏺ Resuming. Re-running the failing test now.\n❯\n"),
    );

    assert!(!runtime.provider_api_error_holds.contains_key(&window_id));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running),
        "the pane must go back to reporting the work it resumed"
    );
    assert!(
        !runtime
            .window_details
            .get(&window_id)
            .is_some_and(|detail| detail.contains("529")),
        "a released hold must not leave its reason behind"
    );
}

/// AC-1/AC-2 end to end: the canvas snapshot is what Issues joins
/// into its status rows, so the state and the reason have to survive the trip
/// out of the runtime, not just exist inside it.
#[test]
fn the_window_snapshot_carries_the_api_error_state_and_reason() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    let observed = |runtime: &AppRuntime| {
        runtime
            .scheduler_window_snapshot_for_tab("tab-1", "2026-09-22T01:13:00Z")
            .expect("snapshot")
            .windows
            .into_iter()
            .find(|observed| observed.window_id == window_id)
            .expect("the window is on the canvas")
    };

    let healthy = observed(&runtime);
    assert_eq!(healthy.status, WindowProcessStatus::Running);
    assert_eq!(
        healthy.hold_reason, None,
        "a working pane must not claim to be held"
    );

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    let held = observed(&runtime);
    assert_eq!(
        held.status,
        WindowProcessStatus::Waiting,
        "the state the Monitor joins must be the corrected one"
    );
    let reason = held.hold_reason.expect("the snapshot names the cause");
    assert!(reason.contains("529"), "{reason}");
    assert!(reason.contains("Overloaded"), "{reason}");
}

/// Quota exhaustion is the more specific diagnosis, is corroborated by the
/// usage poller, and carries a reset instant. It must not be displaced by the
/// weaker reading.
#[test]
fn a_quota_hold_outranks_an_api_error_on_the_same_pane() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );
    assert!(runtime.provider_quota_holds.contains_key(&window_id));

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    assert!(
        !runtime.provider_api_error_holds.contains_key(&window_id),
        "the quota hold already explains this pane"
    );
    assert!(
        runtime
            .window_details
            .get(&window_id)
            .is_some_and(|detail| detail.contains("usage limit")),
        "the quota reason must survive"
    );
}

/// Issue #3616: Claude does not exit when its quota runs out — the pane stays
/// alive showing the notice and stops responding, which reads as a healthy
/// `idle` agent.
///
/// A notice that has only just appeared is not yet a block: the settle window
/// exists so a pane that merely *rendered* the sentence (an agent working on
/// this very Issue does) is not released out from under itself.
#[test]
fn a_live_quota_notice_becomes_a_hold_only_after_the_settle_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    assert!(
        !runtime.provider_quota_holds.contains_key(&window_id),
        "a freshly rendered notice must not release a live launch"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Idle),
        "the pane keeps its own state until the block is confirmed"
    );

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );

    assert!(
        runtime.provider_quota_holds.contains_key(&window_id),
        "a notice that persists without any agent activity is a block"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting),
        "a live but quota-blocked pane must not read as a healthy idle agent"
    );
    // Issue #9052: the work goes on with another tool, never with a second
    // session of the limited one.
    assert!(runtime.pane_is_out_of_quota_on_another_tool(&window_id, "codex"));
    assert!(!runtime.pane_is_out_of_quota_on_another_tool(&window_id, "claude"));
}

/// Issue #3616: a hook arrival proves the agent is working, so the candidate is
/// abandoned. This is what keeps an agent that renders the sentence mid-task
/// from ever being released.
#[test]
fn agent_activity_abandons_a_pending_quota_candidate() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) =
        startup_policy_runtime(temp.path(), gwt_agent::AgentId::ClaudeCode);
    let owner = project_owner_fixture(&mut runtime, &window_id);
    let pane = owner_runtime_probe(&runtime, &window_id);
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    pane.pane
        .lock()
        .unwrap()
        .process_bytes(format!("\x1b[2J\x1b[H{}", current_claude_usage_limit_screen()).as_bytes());
    // The existing observation seam supplies policy time; the host's deadline
    // loop cannot race the synthetic settle interval ahead of the tool hook.
    let first_seen = gwt_core::timestamp::UtcTimestamp::now() + time::Duration::hours(1);
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        first_seen,
        Instant::now(),
    ))
    .unwrap();
    assert!(owner_runtime_probe(&runtime, &window_id)
        .policy
        .quota_candidate_since
        .is_some());
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    assert!(owner_runtime_probe(&runtime, &window_id)
        .policy
        .quota_candidate_since
        .is_none());
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        first_seen + time::Duration::minutes(5),
        Instant::now(),
    ))
    .unwrap();
    assert!(
        owner_runtime_probe(&runtime, &window_id)
            .policy
            .quota_hold
            .is_none(),
        "the agent ran a tool after the notice appeared, so it is not blocked"
    );

    // Its turn ended with the notice, and the account reads as used up.
    policy_owner_hook(&owner, &pane, "Stop", "idle");
    let mut exhausted = gwt_core::usage::ProviderUsage::degraded(
        gwt_core::usage::UsageProvider::ClaudeCode,
        gwt_core::usage::UsageState::Ok,
    );
    exhausted.account_id = Some("account-a".into());
    exhausted.limit_reached = true;
    owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::ProviderUsageSnapshot {
            accounts: vec![exhausted],
        },
    ))
    .unwrap();
    assert!(owner_runtime_probe(&runtime, &window_id)
        .policy
        .quota_hold
        .is_some());
    let mut replacement = gwt_core::usage::ProviderUsage::degraded(
        gwt_core::usage::UsageProvider::ClaudeCode,
        gwt_core::usage::UsageState::NoData,
    );
    replacement.account_id = Some("account-b".into());
    owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::ProviderUsageSnapshot {
            accounts: vec![replacement],
        },
    ))
    .unwrap();
    assert!(owner_runtime_probe(&runtime, &window_id)
        .policy
        .released_quota_notice
        .is_some());
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    let recovered = owner_runtime_probe(&runtime, &window_id);
    assert!(recovered.policy.released_quota_notice.is_none());
    assert!(recovered.policy.quota_hold.is_none());
    assert!(pane.pty.try_wait().unwrap().is_none());
    close_test_owner_runtime(&mut runtime, &window_id);
    assert!(pane.pty.tree_exit_confirmed());
}

/// Issue #3616: Claude Code names the limit itself when a turn ends on it, so
/// the notice on the screen needs no two minutes to be believed. Neither the
/// report nor the notice makes a hold alone.
#[test]
fn a_turn_the_cli_reports_as_refused_holds_as_soon_as_its_notice_shows() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) =
        startup_policy_runtime(temp.path(), gwt_agent::AgentId::ClaudeCode);
    let owner = project_owner_fixture(&mut runtime, &window_id);
    let pane = owner_runtime_probe(&runtime, &window_id);
    let paint = |screen: &str| {
        pane.pane
            .lock()
            .unwrap()
            .process_bytes(format!("\x1b[2J\x1b[H{screen}").as_bytes());
    };
    let refused = || {
        let session = pane.session.as_ref().unwrap();
        let mut event = runtime_hook_state_for_event("running", "StopFailure", &session.id);
        event.kind = gwt::RuntimeHookEventKind::Forward;
        event.status = None;
        event.project_root = session
            .project_state_root
            .as_ref()
            .map(|root| root.display().to_string());
        event.agent_session_id = None;
        event.occurred_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        owner_fixture_block_on(async {
            assert_eq!(
                pane.runtime_hook(&event).await.unwrap(),
                reqwest::StatusCode::NO_CONTENT,
            );
            owner
                .command(gwt::project_runtime::events::OwnerCommand::Health)
                .await
                .unwrap();
        });
        owner_runtime_probe(&runtime, &window_id)
    };

    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    paint("> running cargo test");
    let without_a_notice = refused();
    assert!(without_a_notice.policy.quota_hold.is_none());
    assert_eq!(without_a_notice.status, WindowProcessStatus::Running);

    // The turn went on, so the report is spent.
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    paint(&current_claude_usage_limit_screen());
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let observe = || {
        owner_fixture_block_on(owner.observe_runtime_policy(
            &pane.id,
            pane.incarnation,
            now,
            Instant::now(),
        ))
        .unwrap();
        owner_runtime_probe(&runtime, &window_id)
    };
    assert!(observe().policy.quota_hold.is_none());

    let held = refused();
    assert!(held.policy.quota_hold.is_some());
    assert_eq!(held.status, WindowProcessStatus::Waiting);

    // Reported before the notice was painted.
    policy_owner_hook(&owner, &pane, "UserPromptSubmit", "running");
    paint("> go on");
    assert!(refused().policy.quota_hold.is_none());
    paint(&current_claude_usage_limit_screen());
    assert!(observe().policy.quota_hold.is_some());

    close_test_owner_runtime(&mut runtime, &window_id);
    assert!(pane.pty.tree_exit_confirmed());
}

/// Issue #3616: the notice leaving the screen abandons the candidate too.
#[test]
fn a_redrawn_screen_abandons_a_pending_quota_candidate() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some("> running cargo test\ncompiling gwt v9.81.0"),
        instant("2026-08-17T09:21:00Z"),
    );
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );

    assert!(
        !runtime.provider_quota_holds.contains_key(&window_id),
        "the settle clock restarts when the notice leaves the screen"
    );
}

/// Issue #3616: when the usage poller independently reports the account out of
/// quota, the settle window is unnecessary — two independent sources agree, so
/// waiting only prolongs a held slot.
#[test]
fn a_corroborated_quota_notice_holds_immediately() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");
    runtime.set_provider_usage_accounts(vec![gwt_core::usage::ProviderUsage {
        provider: gwt_core::usage::UsageProvider::ClaudeCode,
        pool_account_id: None,
        last_limit: None,
        account_id: None,
        account_label: None,
        plan: None,
        extra_usage: None,
        credits: None,
        windows: vec![gwt_core::usage::UsageWindow::new(
            gwt_core::usage::WindowKind::Weekly,
            100.0,
            Some(instant("2026-08-19T21:00:00Z")),
        )],
        limit_reached: true,
        state: gwt_core::usage::UsageState::Ok,
        fetched_at: None,
    }]);

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );

    assert!(
        runtime.provider_quota_holds.contains_key(&window_id),
        "the poller already confirmed the account is out; no settle window is needed"
    );
}

/// Issue #5597: the periodic sweep must work without another account change.
///
/// A blocked pane emits no further output, so the output path alone would leave
/// the candidate pending forever — the launch would keep its slot for the whole
/// multi-day window, which is the harm this Issue is about.
#[test]
fn the_usage_snapshot_tick_promotes_a_settled_candidate() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) =
        startup_policy_runtime(temp.path(), gwt_agent::AgentId::ClaudeCode);
    let owner = project_owner_fixture(&mut runtime, &window_id);
    let pane = owner_runtime_probe(&runtime, &window_id);
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    pane.pane
        .lock()
        .unwrap()
        .process_bytes(format!("\x1b[2J\x1b[H{}", current_claude_usage_limit_screen()).as_bytes());
    let first_seen = gwt_core::timestamp::UtcTimestamp::now() + time::Duration::hours(1);
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        first_seen,
        Instant::now(),
    ))
    .unwrap();
    assert!(owner_runtime_probe(&runtime, &window_id)
        .policy
        .quota_candidate_since
        .is_some());

    // The fixed owner deadline loop owns the sweep. Its existing observation
    // seam rechecks the same actual parser without requiring further output.
    let owner_source = include_str!("../../project_runtime/owner.rs");
    let tick = owner_source
        .split("fn tick_runtime_policies(")
        .nth(1)
        .unwrap()
        .split("fn observe_owner_screen_policy(")
        .next()
        .unwrap();
    assert!(tick.contains(".quota_candidate_due"));
    assert!(tick.contains("self.observe_owner_screen_policy"));
    pane.pane.lock().unwrap().process_bytes(b"\x1b[2J\x1b[H");
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        first_seen + time::Duration::minutes(5),
        Instant::now(),
    ))
    .unwrap();

    assert!(
        owner_runtime_probe(&runtime, &window_id)
            .policy
            .quota_candidate_since
            .is_none(),
        "a candidate whose notice can no longer be seen must not survive the sweep"
    );
    assert!(
        owner_runtime_probe(&runtime, &window_id)
            .policy
            .quota_hold
            .is_none(),
        "and it must never be promoted on an unverifiable screen"
    );
    close_test_owner_runtime(&mut runtime, &window_id);
    assert!(pane.pty.tree_exit_confirmed());
}

/// Issue #3616: an exhausted account must not stall panes running on a
/// different provider.
#[test]
fn a_different_providers_exhaustion_does_not_corroborate_this_pane() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "codex");
    runtime.set_provider_usage_accounts(vec![gwt_core::usage::ProviderUsage {
        provider: gwt_core::usage::UsageProvider::ClaudeCode,
        pool_account_id: None,
        last_limit: None,
        account_id: None,
        account_label: None,
        plan: None,
        extra_usage: None,
        credits: None,
        windows: Vec::new(),
        limit_reached: true,
        state: gwt_core::usage::UsageState::Ok,
        fetched_at: None,
    }]);

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CODEX_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );

    assert!(
        runtime.provider_quota_candidates.contains_key(&window_id),
        "precondition: the Codex notice was recognized, so this is the scoping check"
    );
    assert!(
        !runtime.provider_quota_holds.contains_key(&window_id),
        "Claude running out says nothing about this Codex pane, so the settle \
         window must still apply"
    );
}

/// Issue #3616: the whole chain against a real PTY, from bytes on a vt100
/// screen to the pane state a client renders.
///
/// Every other test in this group injects the screen as a string, so the one
/// seam they cannot cover is the one that failed in production: reading the
/// provider's words off a live pane. The notice is written by a real child
/// process through a real pty, wrapped by the terminal exactly as a provider
/// CLI's output would be.
#[cfg(unix)]
#[test]
fn a_real_pty_rendering_the_notice_puts_its_pane_into_waiting() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (reset_date, printed_reset) = upcoming_claude_reset();
    let script = format!(
        "printf '\\n> read the file\\n\\n'; \
         printf \"You've hit your weekly limit \\302\\267 resets {printed_reset} at 6am (Asia/Tokyo)\\n\"; \
         read -r release; \
         printf '/usage-credits to finish what you are working on.\\n'; \
         sleep 30"
    );
    let (owner, pane) = policy_owner_fixture(temp.path(), gwt_agent::AgentId::ClaudeCode, &script);
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    let mut output = owner.subscribe();
    let wait_screen = |output: &mut tokio::sync::broadcast::Receiver<
        gwt::project_runtime::events::OwnerEvent,
    >,
                       marker: &str| {
        owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bound real child-to-owner output delivery; the notice/release handshake establishes ordering.
            tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                loop {
                    let screen = pane.pane.lock().unwrap().screen().contents();
                    if screen.contains(marker) {
                        break screen;
                    }
                    output.recv().await.unwrap();
                }
            })
            .await
            .expect("actual provider notice reaches its owner parser")
        })
    };
    wait_screen(&mut output, "weekly limit");
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        gwt_core::timestamp::UtcTimestamp::now(),
        Instant::now(),
    ))
    .unwrap();
    let heading = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
    assert!(
        heading.policy.quota_candidate_since.is_none() && heading.policy.quota_hold.is_none(),
        "a heading without its native refusal footer must not form a quota candidate or hold"
    );
    pane.pty.write_input(b"\n").unwrap();
    wait_screen(
        &mut output,
        "/usage-credits to finish what you are working on.",
    );
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        gwt_core::timestamp::UtcTimestamp::now(),
        Instant::now(),
    ))
    .unwrap();
    let candidate = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
    assert!(
        candidate.policy.quota_hold.is_none(),
        "the settle window still applies to a real pane"
    );
    let settled = candidate
        .policy
        .quota_candidate_since
        .expect("actual owner observed the complete notice")
        + time::Duration::seconds(300);
    owner_fixture_block_on(owner.observe_runtime_policy(
        &pane.id,
        pane.incarnation,
        settled,
        Instant::now(),
    ))
    .unwrap();
    let current = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
    assert_eq!(
        current.status,
        WindowProcessStatus::Waiting,
        "a real pane showing a real notice must render as waiting, not idle; screen: {:?}",
        pane.pane.lock().unwrap().screen().contents()
    );
    let hold = current
        .policy
        .quota_hold
        .expect("the owner recorded its hold");
    let gwt::SchedulerFailure::ProviderUsageLimit {
        provider,
        resets_at,
        ..
    } = hold
    else {
        panic!("expected provider usage limit hold, got {hold:?}");
    };
    assert_eq!(provider, "claude");
    let local = settled.local_datetime();
    let expected_reset = reset_date
        .with_hms(6, 0, 0)
        .unwrap()
        .assume_offset(local.offset());
    let expected_reset =
        gwt_core::timestamp::UtcTimestamp::from_unix_seconds(expected_reset.unix_timestamp())
            .unwrap()
            .to_rfc3339_seconds();
    assert_eq!(
        resets_at.as_deref(),
        Some(expected_reset.as_str()),
        "the reset instant survives the actual PTY round trip in the machine's local zone"
    );
    assert!(
        current
            .detail
            .as_ref()
            .is_some_and(|detail| detail.contains("usage limit")),
        "the actual owner must say why its pane is waiting"
    );
    super::pane_control_tests::control_close(&owner, &pane);
}

/// Issue #3616: an ordinary clean exit is untouched by the quota path.
#[test]
fn an_ordinary_clean_agent_exit_still_reaches_the_stopped_state() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window(
        "tab-1",
        "codex-1",
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "codex-1");
    runtime.active_agent_sessions.insert(
        window_id.clone(),
        sample_active_agent_session("tab-1", &window_id),
    );
    let _ = runtime.handle_runtime_hook_event(runtime_hook_state_for_event(
        "Idle",
        "Stop",
        "session-1",
    ));

    let _ = runtime.handle_runtime_status_with_exit_confirmation(
        window_id.clone(),
        WindowProcessStatus::Stopped,
        Some("Process exited".to_string()),
        true,
    );

    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Stopped)
    );
}

#[test]
fn app_runtime_live_hook_recovery_clears_recoverable_pty_error_marker() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = startup_policy_runtime(temp.path(), gwt_agent::AgentId::Codex);
    let owner = project_owner_fixture(&mut runtime, &window_id);
    let pane = owner_runtime_probe(&runtime, &window_id);
    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    let mut source = owner.subscribe();
    for _ in 0..2 {
        owner_fixture_block_on(
            owner.pane_event(gwt::pane_runtime::PaneRuntimeEvent::Status {
                id: pane.id.clone(),
                incarnation: pane.incarnation,
                status: WindowProcessStatus::Error,
                detail: Some("transient pty error".into()),
                exit_confirmed: false,
            }),
        )
        .unwrap();
    }
    relay_approval_owner_events(&mut runtime, &window_id, &mut source);
    assert!(
        owner_runtime_probe(&runtime, &window_id)
            .policy
            .recoverable_error
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Error)
    );
    assert!(!runtime.runtimes[&window_id].exit_confirmed);
    assert!(pane.pty.try_wait().unwrap().is_none());
    assert_eq!(
        runtime.active_agent_sessions[&window_id].session_id,
        pane.session.as_ref().unwrap().id
    );

    policy_owner_hook(&owner, &pane, "PreToolUse", "running");
    relay_approval_owner_events(&mut runtime, &window_id, &mut source);
    assert!(
        !owner_runtime_probe(&runtime, &window_id)
            .policy
            .recoverable_error,
        "live hook recovery must end the stale PTY Error duplicate window"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running)
    );
    assert!(pane.pty.try_wait().unwrap().is_none());
    owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::Close {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
        }),
    )
    .unwrap();
    relay_approval_owner_events(&mut runtime, &window_id, &mut source);
    assert!(!runtime.active_agent_sessions.contains_key(&window_id));
    assert!(pane.pty.tree_exit_confirmed());
}

#[test]
fn app_runtime_active_work_projection_filters_stale_saved_agents_when_no_agent_is_live() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    projection.status_category = gwt_core::workspace_projection::WorkspaceStatusCategory::Active;
    projection.status_text = "Old agent is running".to_string();
    projection
        .agents
        .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
            session_id: "stale-session".to_string(),
            window_id: Some("tab-1::agent-1".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            current_focus: Some("Old focus".to_string()),
            title_summary: None,
            worktree_path: None,
            branch: Some("work/old".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status:
                gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save stale projection");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");

    assert_eq!(view.active_agents, 0);
    assert_eq!(view.blocked_agents, 0);
    assert!(view.agents.is_empty());
    assert_eq!(view.status_category, "idle");
    assert_eq!(view.status_text, "No active work");
}

#[test]
fn app_runtime_active_work_projection_resets_stale_current_identity_when_no_agent_is_live() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    projection.title = "PR-2525".to_string();
    projection.status_category = gwt_core::workspace_projection::WorkspaceStatusCategory::Active;
    projection.status_text = "Old PR is active".to_string();
    projection.summary = Some("Old PR summary".to_string());
    projection.owner = Some("PR-2525".to_string());
    projection.next_action = Some("Review old PR".to_string());
    projection.board_refs = vec!["board-old".to_string()];
    projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
        branch: Some("work/old".to_string()),
        worktree_path: Some(repo.join("work-old")),
        base_branch: Some("origin/develop".to_string()),
        pr_number: Some(2525),
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: gwt_core::timestamp::UtcTimestamp::now(),
    });
    projection
        .agents
        .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
            session_id: "stale-session".to_string(),
            window_id: Some("tab-1::agent-1".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            current_focus: Some("Old focus".to_string()),
            title_summary: Some("Old title".to_string()),
            worktree_path: None,
            branch: Some("work/old".to_string()),
            last_board_entry_id: Some("board-old".to_string()),
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status:
                gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save stale projection");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");

    assert_eq!(view.title, "Repo Work");
    assert_eq!(view.status_category, "idle");
    assert_eq!(view.status_text, "No active work");
    assert_eq!(view.summary, None);
    assert_eq!(view.owner, None);
    assert_eq!(view.next_action, None);
    assert_eq!(view.branch, None);
    assert_eq!(view.worktree_path, None);
    assert_eq!(view.pr_number, None);
    assert!(view.board_refs.is_empty());
}

#[test]
fn app_runtime_active_work_projection_filters_stale_agent_when_window_id_is_reused() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let window_id = "tab-1::agent-1";
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    projection.status_category = gwt_core::workspace_projection::WorkspaceStatusCategory::Active;
    projection.status_text = "Old agent is running".to_string();
    projection
        .agents
        .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
            session_id: "stale-session".to_string(),
            window_id: Some(window_id.to_string()),
            agent_id: "codex".to_string(),
            display_name: "Old Codex".to_string(),
            status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            current_focus: Some("Old focus".to_string()),
            title_summary: Some("Old title".to_string()),
            worktree_path: None,
            branch: Some("work/old".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status:
                gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save stale projection");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.active_agent_sessions.insert(
        window_id.to_string(),
        ActiveAgentSession {
            window_id: window_id.to_string(),
            session_id: "live-session".to_string(),
            agent_id: "codex".to_string(),
            branch_name: "work/live".to_string(),
            display_name: "Live Codex".to_string(),
            worktree_path: repo.join("../repo-work-live"),
            agent_project_root: repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "tab-1".to_string(),
        },
    );

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");

    assert_eq!(view.active_agents, 1);
    assert_eq!(view.blocked_agents, 0);
    assert_eq!(view.agents.len(), 1);
    assert_eq!(view.agents[0].session_id, "live-session");
    assert_eq!(view.agents[0].display_name, "Live Codex");
    assert!(!view
        .agents
        .iter()
        .any(|agent| agent.session_id == "stale-session"));
}

#[test]
fn app_runtime_active_work_projection_includes_recent_workspace_journal_entries() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    gwt_core::workspace_projection::update_workspace_projection_with_journal(
        &repo,
        gwt_core::workspace_projection::WorkspaceProjectionUpdate {
            title: Some("Work".to_string()),
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Idle),
            status_text: Some("Ready for review".to_string()),
            owner: Some("SPEC-2359".to_string()),
            next_action: Some("Review summary".to_string()),
            summary: Some("Overview summary is persisted.".to_string()),
            progress_summary: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("workspace update");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");

    assert_eq!(
        view.summary.as_deref(),
        Some("Overview summary is persisted.")
    );
    assert_eq!(view.journal_entries.len(), 1);
    assert_eq!(
        view.journal_entries[0].summary.as_deref(),
        Some("Overview summary is persisted.")
    );
    assert_eq!(
        view.journal_entries[0].next_action.as_deref(),
        Some("Review summary")
    );
}

#[test]
fn app_runtime_resume_workspace_journal_reuses_existing_branch_as_execution_container() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let branch = "work/20260507-0001";
    run_git(&repo, &["branch", branch]);
    gwt_core::workspace_projection::save_workspace_projection(
        &repo,
        &gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo),
    )
    .expect("save projection");
    append_workspace_resume_journal(
        &repo,
        "journal-reuse",
        temp.path().join("work").join("20260507-0001"),
        "SPEC-2359",
        "Resume the suspended Work card.",
    );
    assert_eq!(
        super::super::workspace_resume_branch_from_journal_project_root(
            &temp.path().join("work").join("20260507-0001"),
            &repo
        )
        .as_deref(),
        Some(branch)
    );
    assert!(super::super::workspace_resume_branch_exists(&repo, branch));
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeWorkspace {
            source: gwt::WorkspaceResumeSource::Journal,
            journal_id: Some("journal-reuse".to_string()),
        },
    );

    let session = runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("launch wizard");
    let view = session.wizard.view();
    assert_eq!(view.title, "Launch Agent");
    assert_eq!(view.branch_name, branch);
    let context = session
        .workspace_resume_context
        .as_ref()
        .expect("workspace resume context");
    assert_eq!(context.owner.as_deref(), Some("SPEC-2359"));
    assert_eq!(
        context.summary.as_deref(),
        Some("Resume the suspended Work card.")
    );
}

#[test]
fn app_runtime_list_resumable_agents_returns_assigned_with_session_toml() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let session_id = "session-resumable-1";
    let projection = projection_with_assigned_agent(&repo, session_id);
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let sessions_dir = temp.path().join("sessions");
    write_resumable_session_for_test(
        &sessions_dir,
        session_id,
        &repo,
        "work/test",
        gwt_agent::AgentId::Codex,
        Some("prior-codex-uuid"),
    );

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ListResumableAgents {
            operation_id: "list-operation".to_string(),
            workspace_id: None,
        },
    );

    let event = events
        .first()
        .expect("backend should respond to ListResumableAgents");
    assert!(matches!(
        &event.target,
        DispatchTarget::Client(client_id) if client_id == "client-1"
    ));
    match &event.event {
        BackendEvent::WorkspaceResumableAgents {
            operation_id,
            agents,
            ..
        } => {
            assert_eq!(operation_id, "list-operation");
            assert_eq!(agents.len(), 1, "single assigned agent must surface");
            assert_eq!(agents[0].session_id, session_id);
            assert!(matches!(
                agents[0].resume_kind,
                gwt::ResumableAgentResumeKind::Session
            ));
        }
        other => panic!("unexpected backend event: {other:?}"),
    }
}

#[test]
fn app_runtime_list_resumable_agents_includes_unassigned_agents_with_session_toml() {
    // SPEC-2359 US-42 follow-up: production projections often store
    // agents with `affiliation_status = unassigned` (no explicit
    // `workspace join` step). Resume Picker must still offer them as
    // candidates when a Session toml is on disk; otherwise users see
    // "No resumable agents" for every Workspace they did not
    // manually ensure / join.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let session_id = "session-unassigned-1";
    let mut projection = projection_with_assigned_agent(&repo, session_id);
    projection.agents[0].affiliation_status =
        gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Unassigned;
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let sessions_dir = temp.path().join("sessions");
    write_resumable_session_for_test(
        &sessions_dir,
        session_id,
        &repo,
        "work/test",
        gwt_agent::AgentId::Codex,
        Some("agent-session-uuid"),
    );

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ListResumableAgents {
            operation_id: "list-operation".to_string(),
            workspace_id: None,
        },
    );

    match events.first().map(|outbound| &outbound.event) {
        Some(BackendEvent::WorkspaceResumableAgents { agents, .. }) => {
            assert_eq!(
                agents.len(),
                1,
                "Unassigned agent with a backing Session toml must still surface",
            );
            assert_eq!(agents[0].session_id, session_id);
        }
        other => panic!("unexpected backend event: {other:?}"),
    }
}

#[test]
fn app_runtime_list_resumable_agents_includes_live_session_as_running() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let session_id = "session-live-1";
    let projection = projection_with_assigned_agent(&repo, session_id);
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let sessions_dir = temp.path().join("sessions");
    write_resumable_session_for_test(
        &sessions_dir,
        session_id,
        &repo,
        "work/test",
        gwt_agent::AgentId::Codex,
        Some("agent-session-uuid"),
    );

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut live = sample_active_agent_session("tab-1", "window-1");
    live.session_id = session_id.to_string();
    runtime
        .active_agent_sessions
        .insert("window-1".to_string(), live);

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ListResumableAgents {
            operation_id: "list-operation".to_string(),
            workspace_id: None,
        },
    );

    match events.first().map(|outbound| &outbound.event) {
        Some(BackendEvent::WorkspaceResumableAgents { agents, .. }) => {
            assert_eq!(
                agents.len(),
                1,
                "live session should appear with Running status"
            );
            assert_eq!(
                agents[0].lifecycle_status,
                Some(gwt::ResumableAgentLifecycleStatus::Running),
            );
            assert_eq!(
                agents[0].resume_kind,
                gwt::ResumableAgentResumeKind::Session
            );
        }
        other => panic!("unexpected backend event: {other:?}"),
    }
}

#[test]
fn app_runtime_list_resumable_agents_marks_idless_codex_as_native_picker() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let session_id = "session-native-picker-1";
    let projection = projection_with_assigned_agent(&repo, session_id);
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let sessions_dir = temp.path().join("sessions");
    write_resumable_session_for_test(
        &sessions_dir,
        session_id,
        &repo,
        "work/test",
        gwt_agent::AgentId::Codex,
        None,
    );

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ListResumableAgents {
            operation_id: "list-operation".to_string(),
            workspace_id: None,
        },
    );

    match events.first().map(|outbound| &outbound.event) {
        Some(BackendEvent::WorkspaceResumableAgents { agents, .. }) => {
            assert_eq!(agents.len(), 1);
            assert_eq!(
                agents[0].resume_kind,
                gwt::ResumableAgentResumeKind::NativePicker,
                "Codex without an exact id should open the provider-native resume picker"
            );
        }
        other => panic!("unexpected backend event: {other:?}"),
    }
}

#[test]
fn app_runtime_list_resumable_agents_uses_workspace_branch_ledger_candidates() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let branch = "work/ledger-resume";
    run_git(&repo, &["branch", branch]);

    let projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection without raw agents");

    let work_id = gwt_core::workspace_projection::canonical_work_id(&repo, Some(branch), None)
        .expect("canonical work id");
    let updated_at =
        gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 6, 17, 9, 0, 0).unwrap();
    let work_item = gwt_core::workspace_projection::WorkItem {
        id: work_id.clone(),
        title: branch.to_string(),
        intent: None,
        summary: None,
        progress_summary: None,
        status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Idle,
        owner: None,
        created_at: updated_at,
        updated_at,
        completed_at: None,
        agents: Vec::new(),
        execution_containers: vec![
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some(branch.to_string()),
                worktree_path: None,
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        ],
        board_refs: Vec::new(),
        related_work_item_ids: Vec::new(),
        events: Vec::new(),
        legacy_metadata_snapshot: None,
        legacy_metadata_authoritative: false,
        legacy_metadata_snapshot_at: None,
        duplicate_event_containers: Default::default(),
        discarded: false,
        discarded_at: None,
    };
    let work_items = gwt_core::workspace_projection::WorkItemsProjection {
        updated_at,
        work_items: vec![work_item],
    };
    let work_items_path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
    fs::create_dir_all(work_items_path.parent().expect("work items parent"))
        .expect("create work items parent");
    gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
        &work_items_path,
        &work_items,
    )
    .expect("save work items projection");

    let sessions_dir = temp.path().join("sessions");
    write_resumable_session_for_test(
        &sessions_dir,
        "session-ledger-codex",
        &repo,
        branch,
        gwt_agent::AgentId::Codex,
        Some("codex-thread-ledger"),
    );

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ListResumableAgents {
            operation_id: "list-operation".to_string(),
            workspace_id: Some(work_id),
        },
    );

    match events.first().map(|outbound| &outbound.event) {
        Some(BackendEvent::WorkspaceResumableAgents { agents, .. }) => {
            assert_eq!(
                agents.len(),
                1,
                "Resume picker must use the same branch ledger candidates as Workspace detail",
            );
            assert_eq!(agents[0].session_id, "session-ledger-codex");
            assert_eq!(agents[0].display_name, "Codex");
            assert_eq!(
                agents[0].resume_kind,
                gwt::ResumableAgentResumeKind::Session
            );
        }
        other => panic!("unexpected backend event: {other:?}"),
    }
}

#[test]
fn app_runtime_resume_workspace_agent_replies_error_when_session_toml_missing() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeWorkspaceAgent {
            operation_id: "resume-operation".to_string(),
            session_id: "missing-session".to_string(),
            agent_session_id: None,
        },
    );

    let event = events
        .first()
        .expect("ResumeWorkspaceAgent must reply on missing session");
    assert!(matches!(
        &event.target,
        DispatchTarget::Client(client_id) if client_id == "client-1"
    ));
    assert!(matches!(
        &event.event,
        BackendEvent::WorkspaceResumeAgentError {
            operation_id,
            session_id,
            message,
        } if operation_id == "resume-operation"
            && session_id == "missing-session"
            && !message.is_empty()
    ));
}

#[test]
fn app_runtime_resume_workspace_agent_ignores_stopped_same_session_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "agent-1");
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "stopped-session".to_string();
    session.window_id = window_id.clone();
    runtime.active_agent_sessions.insert(window_id, session);

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeWorkspaceAgent {
            operation_id: "resume-operation".to_string(),
            session_id: "stopped-session".to_string(),
            agent_session_id: None,
        },
    );

    let event = events
        .first()
        .expect("ResumeWorkspaceAgent should proceed past stopped window");
    assert!(matches!(
        &event.event,
        BackendEvent::WorkspaceResumeAgentError { session_id, message, .. }
            if session_id == "stopped-session" && !message.is_empty()
    ));
}

#[test]
fn app_runtime_resume_workspace_agent_metadata_only_nonpicker_never_starts_new_work() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut session =
        gwt_agent::Session::new(&repo, "work/metadata-only", gwt_agent::AgentId::Copilot);
    session.id = "session-metadata-only".to_string();
    session.agent_session_id = None;
    session.save(&runtime.sessions_dir).expect("save session");

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeWorkspaceAgent {
            operation_id: "resume-operation".to_string(),
            session_id: session.id.clone(),
            agent_session_id: None,
        },
    );

    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::WorkspaceResumeAgentError {
            session_id,
            message,
            ..
        } if session_id == "session-metadata-only"
            && message.contains("saved conversation")
    )));
    assert!(events.iter().all(|event| !matches!(
        &event.event,
        BackendEvent::WorkspaceResumeAgentStarted { .. }
    )));
}

// SPEC-2359 US-79: a Session whose worktree was removed on this machine can
// still be resumed when the branch is available locally/remotely. The launch
// path must be allowed to materialize the worktree again.
#[test]
fn app_runtime_resume_workspace_agent_materializes_missing_worktree_when_branch_exists() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let branch = "feature/ghost";
    run_git(&repo, &["branch", branch]);
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let ghost_worktree = temp.path().join("ghost-worktree");
    let mut session = gwt_agent::Session::new(&ghost_worktree, branch, gwt_agent::AgentId::Codex);
    session.id = "session-ghost".to_string();
    session.agent_session_id = Some("conv-ghost".to_string());
    session.save(&runtime.sessions_dir).expect("save session");

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeWorkspaceAgent {
            operation_id: "resume-operation".to_string(),
            session_id: "session-ghost".to_string(),
            agent_session_id: None,
        },
    );

    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::WorkspaceResumeAgentStarted {
                session_id,
                branch: Some(started_branch),
                ..
            }
                if session_id == "session-ghost" && started_branch == branch
        )),
        "branch-materializable missing worktree should enter launch materialization and ack"
    );
    assert!(
        events.iter().all(|event| !matches!(
            &event.event,
            BackendEvent::WorkspaceResumeAgentError { message, .. }
                if message.contains("Worktree path not found")
        )),
        "missing worktree alone must not be a synchronous resume error"
    );
}

#[test]
fn app_runtime_list_resumable_agents_filters_session_when_worktree_and_branch_missing() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let session_id = "session-branch-gone";
    let projection = projection_with_assigned_agent(&repo, session_id);
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let sessions_dir = temp.path().join("sessions");
    write_resumable_session_for_test(
        &sessions_dir,
        session_id,
        &temp.path().join("deleted-worktree"),
        "feature/deleted",
        gwt_agent::AgentId::Codex,
        Some("conv-deleted"),
    );

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ListResumableAgents {
            operation_id: "list-operation".to_string(),
            workspace_id: None,
        },
    );

    match events.first().map(|outbound| &outbound.event) {
        Some(BackendEvent::WorkspaceResumableAgents { agents, .. }) => {
            assert!(
                agents.is_empty(),
                "exact Session Resume candidates require an existing worktree or materializable branch"
            );
        }
        other => panic!("unexpected backend event: {other:?}"),
    }
}

// SPEC-2359 D1: requesting a *specific* past conversation while a live window
// is running a *different* conversation must surface a visible error, not
// silently focus the live window (which would drop the requested resume).
#[test]
fn app_runtime_resume_workspace_agent_errors_when_live_window_runs_other_conversation() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "agent-1");
    let mut active = sample_active_agent_session("tab-1", &window_id);
    active.session_id = "work-live".to_string();
    active.window_id = window_id.clone();
    runtime.active_agent_sessions.insert(window_id, active);

    // The live window is running "conv-current"; the user clicked Resume on
    // an older conversation ("conv-old").
    let mut session = gwt_agent::Session::new(&repo, "feature/live", gwt_agent::AgentId::Codex);
    session.id = "work-live".to_string();
    session.agent_session_id = Some("conv-current".to_string());
    session.save(&runtime.sessions_dir).expect("save session");

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeWorkspaceAgent {
            operation_id: "resume-operation".to_string(),
            session_id: "work-live".to_string(),
            agent_session_id: Some("conv-old".to_string()),
        },
    );

    let event = events
        .first()
        .expect("resume must reply on conversation conflict");
    assert!(matches!(
        &event.event,
        BackendEvent::WorkspaceResumeAgentError { session_id, message, .. }
            if session_id == "work-live" && message.contains("different conversation")
    ));
}

#[test]
fn app_runtime_latest_branch_resume_picks_newest_resumable_session() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let sessions_dir = temp.path().join("sessions");
    fs::create_dir_all(&sessions_dir).expect("sessions dir");

    let mut older = gwt_agent::Session::new(&repo, "work/manual-resume", gwt_agent::AgentId::Codex);
    older.id = "session-older".to_string();
    older.agent_session_id = Some("native-older".to_string());
    older.last_activity_at =
        gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 21, 9, 0, 0).unwrap();
    older.updated_at = older.last_activity_at;
    older.created_at = older.last_activity_at;
    older.save(&sessions_dir).expect("save older session");

    let mut newer = gwt_agent::Session::new(&repo, "work/manual-resume", gwt_agent::AgentId::Codex);
    newer.id = "session-newer".to_string();
    newer.agent_session_id = Some("native-newer".to_string());
    newer.last_activity_at =
        gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 21, 10, 0, 0).unwrap();
    newer.updated_at = newer.last_activity_at;
    newer.created_at = newer.last_activity_at;
    newer.save(&sessions_dir).expect("save newer session");

    let mut metadata_only =
        gwt_agent::Session::new(&repo, "work/manual-resume", gwt_agent::AgentId::Codex);
    metadata_only.id = "session-metadata-only".to_string();
    metadata_only.agent_session_id = None;
    metadata_only.last_activity_at =
        gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 21, 11, 0, 0).unwrap();
    metadata_only.updated_at = metadata_only.last_activity_at;
    metadata_only.created_at = metadata_only.last_activity_at;
    metadata_only
        .save(&sessions_dir)
        .expect("save metadata-only session");

    let runtime = sample_runtime(temp.path(), Vec::new(), None);

    let selected = runtime
        .latest_resumable_branch_session(&repo, "work/manual-resume")
        .expect("latest resumable session");

    assert_eq!(selected.id, "session-newer");
    assert_eq!(selected.agent_session_id.as_deref(), Some("native-newer"));
}

#[test]
fn app_runtime_latest_branch_resume_reflects_sessions_refreshed_after_cache_load() {
    // #2995 regression: the managed hook CLI persists a session's real
    // agent_session_id out-of-process *after* the GUI loaded its in-memory
    // session cache. The branch load's disk-fresh refresh
    // (apply_refreshed_launch_wizard_sessions, dispatched off-thread) must
    // make such a session resumable without a full process restart — the
    // gwt daemon/tray process otherwise keeps the stale cache alive.
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let sessions_dir = temp.path().join("sessions");
    fs::create_dir_all(&sessions_dir).expect("sessions dir");

    // Runtime constructed first, so its in-memory cache starts empty.
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    assert!(
        runtime
            .latest_resumable_branch_session(&repo, "work/late-write")
            .is_none(),
        "no session exists yet"
    );

    // Session TOML appears on disk afterwards (hook CLI writing the native
    // agent_session_id post-launch). The stale cache still cannot see it.
    let mut session = gwt_agent::Session::new(&repo, "work/late-write", gwt_agent::AgentId::Codex);
    session.id = "session-late".to_string();
    session.agent_session_id = Some("native-late".to_string());
    session.save(&sessions_dir).expect("save late session");
    assert!(
        runtime
            .latest_resumable_branch_session(&repo, "work/late-write")
            .is_none(),
        "stale cache must not yet see the late on-disk session"
    );

    // The off-thread branch load refreshes the cache from disk (no main
    // thread session-dir scan); resolution now finds the session.
    runtime
        .apply_refreshed_launch_wizard_sessions(gwt::launch_wizard::load_sessions(&sessions_dir));
    let selected = runtime
        .latest_resumable_branch_session(&repo, "work/late-write")
        .expect("disk-fresh refresh makes the late session resumable");
    assert_eq!(selected.id, "session-late");
    assert_eq!(selected.agent_session_id.as_deref(), Some("native-late"));
}

#[test]
fn app_runtime_open_launch_wizard_shows_only_latest_resume_and_focus_methods() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let sessions_dir = temp.path().join("sessions");
    fs::create_dir_all(&sessions_dir).expect("sessions dir");

    for (session_id, native_session_id, hour) in [
        ("session-older", "native-older", 9),
        ("session-newer", "native-newer", 10),
    ] {
        let mut session =
            gwt_agent::Session::new(&repo, "work/manual-resume", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.agent_session_id = Some(native_session_id.to_string());
        session.last_activity_at =
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 21, hour, 0, 0).unwrap();
        session.updated_at = session.last_activity_at;
        session.created_at = session.last_activity_at;
        session.save(&sessions_dir).expect("save session");
    }
    for (session_id, hour) in [("session-live-older", 11), ("session-live-newer", 12)] {
        let mut session =
            gwt_agent::Session::new(&repo, "work/manual-resume", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.agent_session_id = None;
        session.last_activity_at =
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 21, hour, 0, 0).unwrap();
        session.updated_at = session.last_activity_at;
        session.created_at = session.last_activity_at;
        session
            .save(&sessions_dir)
            .expect("save live session metadata");
    }

    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "branches-1",
        repo,
        WindowPreset::Branches,
        WindowProcessStatus::Ready,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "branches-1");
    for (window, session, display) in [
        ("agent-older", "session-live-older", "Codex Older"),
        ("agent-newer", "session-live-newer", "Codex Newer"),
    ] {
        let agent_window_id = combined_window_id("tab-1", window);
        runtime.active_agent_sessions.insert(
            agent_window_id.clone(),
            ActiveAgentSession {
                window_id: agent_window_id,
                session_id: session.to_string(),
                agent_id: "codex".to_string(),
                branch_name: "work/manual-resume".to_string(),
                display_name: display.to_string(),
                worktree_path: PathBuf::from("/tmp/repo"),
                agent_project_root: "/tmp/repo".to_string(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                tab_id: "tab-1".to_string(),
            },
        );
    }

    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::OpenLaunchWizard {
            id: window_id,
            branch_name: "work/manual-resume".to_string(),
            linked_issue_number: None,
        },
    );

    let view = runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("launch wizard")
        .wizard
        .view();
    assert_eq!(
        view.quick_start_entries
            .iter()
            .map(|entry| entry.resume_session_id.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("native-newer")]
    );
    let continue_method = view
        .start_methods
        .iter()
        .find(|method| method.kind == "continue_last_session")
        .expect("continue method");
    assert!(
        continue_method
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("native-newer"),
        "continue method should describe the latest resumable session"
    );
    let focus_method = view
        .start_methods
        .iter()
        .find(|method| method.kind == "focus_running_session")
        .expect("focus method");
    assert!(
        focus_method.summary.contains("Codex Newer"),
        "focus method should target the latest live session"
    );
}

#[test]
fn app_runtime_resume_branch_latest_returns_branch_error_when_no_resumable_session_exists() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "branches-1",
        repo,
        WindowPreset::Branches,
        WindowProcessStatus::Ready,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "branches-1");

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ResumeBranchLatestAgent {
            id: window_id.clone(),
            branch_name: "work/manual-resume".to_string(),
        },
    );

    assert!(matches!(
        events.first().map(|event| &event.event),
        Some(BackendEvent::BranchError { id, message })
            if id == &window_id && message.contains("No resumable session")
    ));
}

#[test]
fn app_runtime_bootstrap_auto_resumes_clean_waiting_input_session() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    // Restore remains eligible only while this checkout has unlanded work.
    run_git(
        &repo,
        &["commit", "--allow-empty", "-m", "unlanded restore fixture"],
    );
    let worktree = temp.path().join("worktrees").join("auto-resume");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/auto-resume",
            worktree.to_str().expect("worktree path"),
        ],
    );
    let tab = sample_project_tab(
        "tab-auto",
        "Auto Resume",
        worktree.clone(),
        ProjectKind::Git,
        &[],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-auto"));
    for (session_id, native_session_id) in [
        ("session-auto-one", "native-session-one"),
        ("session-auto-two", "native-session-two"),
    ] {
        let worktree = temp.path().join("worktrees").join(session_id);
        let branch = format!("work/{session_id}");
        run_git(
            &repo,
            &["worktree", "add", "-b", &branch, worktree.to_str().unwrap()],
        );
        let mut session = gwt_agent::Session::new(&worktree, &branch, gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.agent_session_id = Some(native_session_id.to_string());
        session.restore_window_on_startup = true;
        session.record_hook_event("Stop");
        session.record_completed_stop();
        session
            .save(&runtime.sessions_dir)
            .expect("save resumable session");
    }

    runtime.bootstrap();
    handle_startup_auto_resume_ready(&mut runtime, "client-1");

    assert_eq!(
        runtime.tabs.len(),
        1,
        "bootstrap should reopen the worktree tab"
    );
    assert!(same_worktree_path(&runtime.tabs[0].project_root, &worktree));
    let agent_windows = runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    assert_eq!(
        agent_windows, 2,
        "exact-resumable sessions in distinct worktrees should restart"
    );
}

#[test]
fn app_runtime_bootstrap_resumes_session_in_linked_worktree_of_workspace_home_tab() {
    // Issue #2942 root cause: the open tab's project_root is the gwt
    // workspace home / main repo, while a resumable agent session lives in
    // a *linked worktree*. `repo_hash` / `project_scope_hash` differ between
    // the two, so scope-hash matching failed and the session never resumed
    // on startup. It must match via the shared main worktree root instead.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    // Restore remains eligible only while this checkout has unlanded work.
    run_git(
        &repo,
        &["commit", "--allow-empty", "-m", "unlanded restore fixture"],
    );
    let worktree = temp.path().join("worktrees").join("linked-resume");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/linked-resume",
            worktree.to_str().expect("worktree path"),
        ],
    );
    // Tab project_root is the workspace home / main repo, NOT the worktree.
    let tab = sample_project_tab("tab-home", "Home", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-home"));
    let mut session = gwt_agent::Session::new(
        &worktree,
        "work/linked-resume",
        gwt_agent::AgentId::ClaudeCode,
    );
    session.id = "sess-linked".to_string();
    session.agent_session_id = Some("native-linked".to_string());
    // A non-matching persisted repo_hash guarantees the scope-hash fallback
    // cannot match; only the main-worktree-root association can.
    session.repo_hash = Some("zz-nonmatching-scope-hash".to_string());
    session.restore_window_on_startup = true;
    session.record_hook_event("Stop");
    session.record_completed_stop();
    session
        .save(&runtime.sessions_dir)
        .expect("save resumable session");

    runtime.bootstrap();
    handle_startup_auto_resume_ready(&mut runtime, "client-1");

    let agent_windows = runtime
        .tab("tab-home")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    assert_eq!(
        agent_windows, 1,
        "a session in a linked worktree must resume into the workspace-home tab"
    );
}

#[test]
fn app_runtime_bootstrap_resumes_unclosed_window_despite_stopped_status() {
    // Issue #2942: a session whose status drifted to Stopped (an idle timeout)
    // must STILL resume on startup when its agent window is still present in
    // the workspace — the user did not explicitly close it. The
    // status-candidate gate would exclude this session on the orphan path;
    // only the "unclosed placeholder" path can restore it.
    //
    // Issue #4441 supersedes the *age* half of that contract, which this test
    // used to assert at 30 hours. #2942 read a surviving placeholder as proof
    // that the user had left the window open, because closing a window removes
    // it from the workspace. Agent panes never close themselves, so in practice
    // the placeholder set became every launch the machine ever performed: 72
    // windows, 55 of them stuck in `starting`, one Issue restored eight times
    // over. "Not explicitly closed" is not the same fact as "open at the last
    // exit", so the 24-hour bound now applies to this path too, and the case is
    // asserted at both ends below.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    // Restore remains eligible only while this checkout has unlanded work.
    run_git(
        &repo,
        &["commit", "--allow-empty", "-m", "unlanded restore fixture"],
    );
    let worktree = temp.path().join("worktrees").join("unclosed-resume");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/unclosed-resume",
            worktree.to_str().expect("worktree path"),
        ],
    );

    // Tab still holds the paused agent placeholder (not closed by the user).
    let mut persisted = empty_workspace_state();
    let mut agent_window =
        sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Stopped);
    agent_window.agent_id = Some("claude".to_string());
    agent_window.session_id = Some("sess-unclosed".to_string());
    persisted.windows.push(agent_window);
    persisted.next_z_index = 2;
    let tab = ProjectTabRuntime {
        id: "tab-unclosed".to_string(),
        title: "Unclosed".to_string(),
        project_root: worktree.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(persisted),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-unclosed"));

    let mut session = gwt_agent::Session::new(
        &worktree,
        "work/unclosed-resume",
        gwt_agent::AgentId::ClaudeCode,
    );
    session.id = "sess-unclosed".to_string();
    session.agent_session_id = Some("native-unclosed".to_string());
    session.record_hook_event("Stop");
    session.record_completed_stop();
    // A launch marks the window as one to restore; this is what separates a
    // window the user left open from one whose agent settled (Issue #4441).
    session.restore_window_on_startup = true;
    // Status drifted to Stopped (would fail the candidate gate on the orphan
    // path) but the window is recent.
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.last_activity_at = gwt_core::timestamp::UtcTimestamp::now() - time::Duration::hours(2);
    session
        .save(&runtime.sessions_dir)
        .expect("save stopped session");

    runtime.bootstrap();
    handle_startup_auto_resume_ready(&mut runtime, "client-1");

    let agent_windows = runtime
        .tab("tab-unclosed")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    assert_eq!(
        agent_windows, 1,
        "an unclosed agent window must resume despite Stopped status"
    );
    assert_eq!(
        runtime.pending_auto_resume_sources.len(),
        1,
        "the resumed unclosed window must track its source session"
    );
}

/// Issue #4441: the other end of the case above — the same unclosed window,
/// aged past the freshness bound, does not come back.
///
/// This is the half of Issue #2942 that #4441 supersedes. Keeping the two
/// assertions adjacent is deliberate: the difference between them is the entire
/// behavioural change, and reading one without the other makes it look like
/// either #2942 or #4441 was simply dropped.
#[test]
fn app_runtime_bootstrap_does_not_resume_an_unclosed_window_past_the_freshness_bound() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = temp.path().join("worktrees").join("stale-unclosed");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/stale-unclosed",
            worktree.to_str().expect("worktree path"),
        ],
    );

    let mut persisted = empty_workspace_state();
    let mut agent_window =
        sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Stopped);
    agent_window.agent_id = Some("claude".to_string());
    agent_window.session_id = Some("sess-stale".to_string());
    persisted.windows.push(agent_window);
    persisted.next_z_index = 2;
    let tab = ProjectTabRuntime {
        id: "tab-stale".to_string(),
        title: "Stale".to_string(),
        project_root: worktree.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(persisted),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-stale"));

    let mut session = gwt_agent::Session::new(
        &worktree,
        "work/stale-unclosed",
        gwt_agent::AgentId::ClaudeCode,
    );
    session.id = "sess-stale".to_string();
    session.agent_session_id = Some("native-stale".to_string());
    session.record_hook_event("Stop");
    session.record_completed_stop();
    session.restore_window_on_startup = true;
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.last_activity_at = gwt_core::timestamp::UtcTimestamp::now() - time::Duration::hours(30);
    session
        .save(&runtime.sessions_dir)
        .expect("save stale stopped session");

    runtime.bootstrap();
    handle_startup_auto_resume_ready(&mut runtime, "client-1");

    assert!(
        runtime.pending_auto_resume_sources.is_empty(),
        "a placeholder older than the freshness bound is relaunch history, not the last-open set"
    );
}

/// Issue #4804 AC-7: finishing the reaper first must not release Monitor
/// deliveries before placeholder-less restores have registered their panes.
#[test]
fn app_runtime_bootstrap_queues_startup_auto_resume_until_surface_ready() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    // Restore remains eligible only while this checkout has unlanded work.
    run_git(
        &repo,
        &["commit", "--allow-empty", "-m", "unlanded restore fixture"],
    );
    let worktree = temp.path().join("worktrees").join("queued-auto-resume");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/queued-auto-resume",
            worktree.to_str().expect("worktree path"),
        ],
    );
    let tab = sample_project_tab(
        "tab-auto",
        "Auto Resume",
        worktree.clone(),
        ProjectKind::Git,
        &[],
    );
    let (mut runtime, recorded) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-auto"));
    runtime.sessions_dir = gwt_core::paths::gwt_sessions_dir();
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load(&runtime.sessions_dir);
    pin_live_pm_fixture_agents(&runtime, temp.path());
    let owner = owner_fixture_block_on(production_owner_fixture(&worktree));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut session = gwt_agent::Session::new(
        &worktree,
        "work/queued-auto-resume",
        gwt_agent::AgentId::Codex,
    );
    session.id = "session-queued-auto".to_string();
    session.agent_session_id = Some("native-queued-auto".to_string());
    session.linked_issue_number = Some(4804);
    session.launch_route = gwt_agent::LaunchRoute::Autonomous;
    session.restore_window_on_startup = true;
    session.record_hook_event("Stop");
    session.record_completed_stop();
    session.update_status(gwt_agent::AgentStatus::Interrupted);
    session
        .save(&runtime.sessions_dir)
        .expect("save resumable session");
    runtime.launch_wizard_cache.record_session(session.clone());

    runtime.bootstrap();
    assert!(
        !runtime.scheduler_materializer_ready(),
        "bootstrap must not advertise a ready materializer before the canvas drain"
    );

    assert!(
        runtime.tabs[0]
            .workspace
            .persisted()
            .windows
            .iter()
            .all(|window| window.preset != WindowPreset::Agent),
        "bootstrap should wait for the frontend canvas bounds before placing restored windows"
    );
    assert_eq!(runtime.pending_startup_auto_resume_sessions.len(), 1);

    let delivery_id = "launch:startup-canvas-gate";
    runtime.scheduler_launch_deliveries.insert(
        delivery_id.to_string(),
        super::super::SchedulerLaunchDeliveryState::LaunchFailed {
            fresh_execution: None,
            retryable: true,
            message: "seeded so the replay settles without a launch".to_string(),
            session_mode: gwt_agent::SessionMode::Normal,
        },
    );
    runtime.auto_launch_scheduler_delivery_events_for_project(
        &worktree,
        4804,
        gwt::LinkedIssueKind::Issue,
        Some(delivery_id.to_string()),
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    // Only queued bootstrap work is run here. The restore's initial worker
    // uses sample_runtime's fixture runner, and no LaunchComplete is applied.
    // After canvas-ready the delivery stays in the per-Issue FIFO until the
    // restore's initial launch completion is applied.
    let queued = std::mem::take(
        &mut *tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for task in queued {
        task();
    }
    runtime.handle_startup_generation_reaper_completed();
    assert_eq!(
        runtime.deferred_scheduler_launches.as_ref().map(Vec::len),
        Some(1),
        "reaper completion alone must retain the delivery until restore panes are registered"
    );
    assert!(!runtime.scheduler_materializer_ready());
    assert!(runtime.scheduler_launch_preparations.is_empty());

    handle_startup_auto_resume_ready(&mut runtime, "client-1");
    let deadline = runtime
        .project_state_for_tab("tab-auto")
        .unwrap()
        .startup_pm_wait_until
        .unwrap();
    assert!(runtime.pending_auto_resume_sources.is_empty());
    assert_eq!(
        runtime.scheduler_launch_queue.len(),
        1,
        "a replay must not overtake the waiting restore"
    );
    with_inline_startup_admission(&mut runtime, |runtime| {
        runtime.retry_startup_pm_waits(deadline)
    });

    let agent_windows = runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    assert_eq!(agent_windows, 1);
    assert_eq!(runtime.pending_auto_resume_sources.len(), 1);
    assert!(runtime.deferred_scheduler_launches.is_none());
    assert!(runtime.scheduler_materializer_ready());
    assert_eq!(
        runtime.scheduler_launch_queue.len(),
        1,
        "both startup conditions release the sentinel delivery to the FIFO exactly once"
    );
    assert!(runtime.scheduler_launch_preparations.is_empty());
    assert!(runtime.pending_launch_delivery_acks.is_empty());
    assert!(runtime.runtimes.is_empty());
    assert!(runtime.active_agent_sessions.is_empty());
    let snapshot = runtime
        .scheduler_window_snapshot_for_tab_cached("tab-auto", "2026-10-21T00:00:00Z")
        .expect("restored canvas snapshot");
    assert_eq!(snapshot.windows.len(), 1);
    assert_eq!(
        snapshot.windows[0].session_id.as_deref(),
        Some("session-queued-auto"),
        "the placeholder retains its source identity before a producing successor attaches"
    );
    assert_eq!(snapshot.windows[0].issue_number, Some(4804));
    assert!(
        snapshot.windows[0].monitor_owned,
        "the restored autonomous pane must occupy a Monitor slot before its provider Session attaches"
    );
    assert!(owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes)
    )
    .unwrap()["panes"]
        .as_array()
        .unwrap()
        .is_empty());

    drain_queued_blocking_tasks(&tasks);
    let completion = take_remote_owner_launch_completion(&recorded);
    assert!(
        matches!(
            &completion.result,
            Ok(super::super::RemoteOwnerLaunchOutcome::Runtime(..))
        ),
        "actual startup restore ACK: {:?}",
        completion.result.as_ref().err()
    );
    runtime.handle_remote_owner_launch_complete(completion);
    assert_eq!(runtime.runtimes.len(), 1);
    let window_id = runtime.runtimes.keys().next().unwrap().clone();
    let projection = &runtime.runtimes[&window_id];
    let actual =
        owner_fixture_block_on(owner.probe(&projection.owner_pane_id, projection.incarnation))
            .unwrap();
    assert_eq!(
        actual
            .session
            .as_ref()
            .unwrap()
            .restore_source_session_id
            .as_deref(),
        Some("session-queued-auto")
    );
    assert_eq!(
        actual.session.as_ref().unwrap().launch_route,
        gwt_agent::LaunchRoute::Autonomous
    );
    assert!(actual.pty.try_wait().unwrap().is_none());
    assert_eq!(runtime.scheduler_launch_queue.len(), 1);
    close_test_owner_runtime(&mut runtime, &window_id);
    assert!(actual.pty.tree_exit_confirmed());
    owner_fixture_block_on(owner.shutdown());
}

/// Issue #3934: a closed agent window leaves its Session durably `Idle` with
/// no runtime sidecar anywhere. The coarse liveness prefilter reads that as
/// "cannot tell" and used to drop the owner before the exact stage ever looked
/// at it, so the generation was held for good and the work could only be
/// restarted under a fresh Issue number. The prefilter may narrow the work the
/// exact stage does; it must never be what decides the outcome.
#[test]
fn startup_reaper_reclaims_a_durably_idle_holder_the_prefilter_calls_unknown() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = temp.path().join("worktrees").join("idle-owner");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/idle-owner",
            worktree.to_str().expect("worktree path"),
        ],
    );
    let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-repo"));
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3934,
    };
    let session_id = "startup-idle-holder";
    let worktrees = seed_defunct_active_owner(
        &runtime.sessions_dir,
        &repo,
        &worktree,
        "work/idle-owner",
        owner,
        session_id,
        gwt_agent::AgentStatus::Idle,
    );

    assert!(
        matches!(
            runtime.classify_nonlocal_active_owner_liveness(session_id),
            ActiveOwnerLiveness::Unknown
        ),
        "the coarse prefilter still cannot classify a durably Idle holder"
    );

    // A seat that waits for the end of a usage limit has no process either, and
    // goes on with this very work after it.
    let status_of = || {
        gwt::cli::execution_state::load_generation_ledger(&worktree, owner)
            .expect("load ledger")
            .expect("ledger")
            .current_effective_status()
    };
    let wait = |at_limit: bool| {
        let saved = serde_json::from_value(serde_json::json!({
            "windows": [{
                "id": "agent-1", "title": "Claude Code", "preset": "agent",
                "geometry": {"x": 0.0, "y": 0.0, "width": 600.0, "height": 400.0},
                "z_index": 1, "status": "waiting", "session_id": session_id,
                "at_limit": at_limit,
            }],
            "next_z_index": 2,
        }))
        .expect("saved windows");
        let path = gwt::persistence::workspace_state_path(&worktree);
        gwt::save_workspace_state(&path, &saved).expect("save windows");
    };
    wait(true);
    let summary = runtime.reap_startup_defunct_active_generations(&worktrees);
    assert_eq!((summary.protected, summary.reaped), (1, 0));
    assert_eq!(
        status_of(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Active)
    );
    wait(false);

    let summary = runtime.reap_startup_defunct_active_generations(&worktrees);

    assert_eq!(
        summary.reaped, 1,
        "the exact stage decides, not the prefilter"
    );
    assert_eq!(
        status_of(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked)
    );
}

/// Issue #3964 AC-2: a launch that died before its agent ever ran leaves the
/// Session durably `Running` with no runtime sidecar anywhere (four of the
/// production rows: #3619 / #3620 / #3623 / #3807). The prefilter reads a
/// Running holder as "cannot tell" and the durable state does not permit
/// reclaim on its own, so the exact stage — which would have found no runtime
/// at all — was never consulted.
#[test]
fn startup_reaper_reclaims_a_durably_running_holder_with_no_runtime() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for status in [
        gwt_agent::AgentStatus::Running,
        gwt_agent::AgentStatus::WaitingInput,
        gwt_agent::AgentStatus::Unknown,
    ] {
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let worktree = temp.path().join("worktrees").join("running-owner");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "work/running-owner",
                worktree.to_str().expect("worktree path"),
            ],
        );
        let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-repo"));
        let owner = gwt::cli::execution_state::ExecutionOwnerKey {
            kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 3964,
        };
        let session_id = "startup-running-holder-without-runtime";
        let worktrees = seed_defunct_active_owner(
            &runtime.sessions_dir,
            &repo,
            &worktree,
            "work/running-owner",
            owner,
            session_id,
            status,
        );

        let summary = runtime.reap_startup_defunct_active_generations(&worktrees);

        assert_eq!(
            summary.reaped, 1,
            "a {status:?} holder with no runtime anywhere is not running: {summary:?}"
        );
        assert_eq!(
            gwt::cli::execution_state::load_generation_ledger(&worktree, owner)
                .expect("load ledger")
                .expect("ledger")
                .current_effective_status(),
            Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked)
        );
    }
}

/// Issue #3964 AC-1: a refused relaunch materializes the worktree again but
/// publishes nothing into it, so the owner ledger is Active while the
/// worktree's trusted pointer/projection pair is missing (production rows
/// #3465 / #3481 / #3567 / #3624 ...). The holder identity used to be read
/// from that missing publication, which silently counted the owner as
/// unchanged on every startup and every scan.
#[test]
fn startup_reaper_heals_a_lost_worktree_publication_before_judging_the_holder() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = temp.path().join("worktrees").join("unpublished-owner");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/unpublished-owner",
            worktree.to_str().expect("worktree path"),
        ],
    );
    let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-repo"));
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3465,
    };
    let session_id = "startup-unpublished-holder";
    let worktrees = seed_defunct_active_owner(
        &runtime.sessions_dir,
        &repo,
        &worktree,
        "work/unpublished-owner",
        owner,
        session_id,
        gwt_agent::AgentStatus::Stopped,
    );
    let trusted_dir =
        gwt::cli::trusted_store::trusted_dir_for_worktree(&worktree).expect("trusted worktree dir");
    fs::remove_file(trusted_dir.join("execution-generation-pointer.json")).expect("drop pointer");
    fs::remove_file(trusted_dir.join("execution-control.json")).expect("drop projection");

    let summary = runtime.reap_startup_defunct_active_generations(&worktrees);

    assert_eq!(
        summary.reaped, 1,
        "the owner ledger is the authority; a lost publication is republished, not skipped: {summary:?}"
    );
    assert!(
        trusted_dir
            .join("execution-generation-pointer.json")
            .is_file(),
        "the reaper republishes the worktree pointer before judging the holder"
    );
    assert!(
        trusted_dir.join("execution-control.json").is_file(),
        "the reaper republishes the worktree projection before judging the holder"
    );
    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&worktree, owner)
            .expect("load ledger")
            .expect("ledger")
            .current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked)
    );
}

/// SPEC-2359 W-37 / Issue #3735: restore selection completes before the
/// generation reaper. The selected exact holder remains Active while another
/// stale owner in the same repository is audited Blocked in the same batch.
/// Issue #5510 AC-3: a terminal Work needs a fresh Session, so its unfinished
/// Active generation must reach the reaper instead of an unbound restore.
#[test]
fn startup_reaper_reaps_stale_owner_but_preserves_selected_restore_holder() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    // Restore remains eligible only while this checkout has unlanded work.
    run_git(
        &repo,
        &["commit", "--allow-empty", "-m", "unlanded restore fixture"],
    );
    let protected_worktree = temp.path().join("worktrees").join("protected-restore");
    let protected_unknown_worktree = temp
        .path()
        .join("worktrees")
        .join("protected-unknown-restore");
    let stale_worktree = temp.path().join("worktrees").join("stale-owner");
    let second_stale_worktree = temp.path().join("worktrees").join("second-stale-owner");
    let terminal_worktree = temp.path().join("worktrees").join("terminal-restore");
    for (branch, worktree) in [
        ("work/protected-restore", &protected_worktree),
        (
            "work/protected-unknown-restore",
            &protected_unknown_worktree,
        ),
        ("work/stale-owner", &stale_worktree),
        ("work/second-stale-owner", &second_stale_worktree),
        ("work/terminal-restore", &terminal_worktree),
    ] {
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                worktree.to_str().expect("worktree path"),
            ],
        );
    }
    let tab = restore_fixture_tab(
        "tab-repo",
        &repo,
        &[("agent-terminal".into(), "startup-terminal-holder".into())],
    );
    let (mut runtime, recorded) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-repo"));
    // The real snapshot reads launch provenance from the canonical Session store.
    runtime.sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let protected_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3735,
    };
    let stale_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3736,
    };
    let protected_unknown_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3737,
    };
    let second_stale_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3738,
    };
    let terminal_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 5510,
    };
    runtime.tabs[0]
        .workspace
        .set_linked_issue_number("agent-terminal", Some(terminal_owner.number));

    for (owner, session_id, worktree, branch, selected_for_restore, exact_binding) in [
        (
            protected_owner,
            "startup-protected-holder",
            protected_worktree.as_path(),
            "work/protected-restore",
            true,
            true,
        ),
        (
            protected_unknown_owner,
            "startup-protected-unknown-holder",
            protected_unknown_worktree.as_path(),
            "work/protected-unknown-restore",
            true,
            false,
        ),
        (
            stale_owner,
            "startup-stale-holder",
            stale_worktree.as_path(),
            "work/stale-owner",
            false,
            true,
        ),
        (
            second_stale_owner,
            "startup-second-stale-holder",
            second_stale_worktree.as_path(),
            "work/second-stale-owner",
            false,
            true,
        ),
        (
            terminal_owner,
            "startup-terminal-holder",
            terminal_worktree.as_path(),
            "work/terminal-restore",
            true,
            true,
        ),
    ] {
        gwt::cli::execution_state::materialize_at_launch(
            worktree,
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .expect("materialize Active execution");
        gwt::cli::execution_state::ensure_generation_ledger(
            worktree,
            owner,
            gwt::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("ensure generation ledger");
        let binding = gwt::cli::execution_state::current_execution_binding(worktree, owner)
            .expect("load current binding")
            .expect("current binding");
        let mut session = gwt_agent::Session::new(worktree, branch, gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.agent_session_id = Some(format!("native-{session_id}"));
        session.linked_issue_number = Some(owner.number);
        if owner == terminal_owner {
            session.launch_route = gwt_agent::LaunchRoute::Autonomous;
        }
        session.restore_window_on_startup = selected_for_restore;
        session.record_hook_event("Stop");
        session.record_completed_stop();
        session.update_status(if selected_for_restore {
            gwt_agent::AgentStatus::Interrupted
        } else {
            gwt_agent::AgentStatus::Stopped
        });
        if exact_binding {
            session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session.id.clone(),
                repo_hash: session.repo_hash.clone().expect("repo hash"),
                owner_kind: "issue".to_string(),
                owner_number: owner.number,
                identity: binding,
                capability_generation: 1,
            });
        }
        session
            .save(&runtime.sessions_dir)
            .expect("save startup holder Session");
    }

    let terminal_agent = ActiveAgentSession {
        session_id: "startup-terminal-holder".into(),
        branch_name: "work/terminal-restore".into(),
        worktree_path: terminal_worktree.clone(),
        agent_project_root: terminal_worktree.display().to_string(),
        ..sample_active_agent_session("tab-repo", "agent-terminal")
    };
    save_workspace_launch_projection(
        &repo,
        &terminal_agent,
        Some("origin/develop"),
        Some(terminal_owner.number),
        Some(terminal_owner),
        None,
        WorkspaceLaunchProjectionKind::StartWork,
        Some(&HashSet::from([terminal_agent.session_id.clone()])),
    )
    .expect("publish terminal holder Work");
    gwt_core::workspace_projection::transact_workspace_close_state_for_work_event_root(
        &repo,
        &terminal_worktree,
        |work, _, _| {
            Ok((
                (),
                vec![gwt_core::workspace_projection::WorkEvent::new(
                    gwt_core::workspace_projection::WorkEventKind::Done,
                    work.id.clone(),
                    gwt_core::timestamp::UtcTimestamp::now(),
                )],
            ))
        },
    )
    .expect("mark Work done before delivery verification");

    save_workspace_state(
        &workspace_state_path(&repo),
        runtime.tabs[0].workspace.persisted(),
    )
    .expect("owner reads the exact terminal restore placeholder");
    let physical_owner = owner_fixture_block_on(production_owner_fixture(&repo));
    let terminal_source_path = runtime.sessions_dir.join("startup-terminal-holder.toml");
    let terminal_source = gwt_agent::Session::load(&terminal_source_path).unwrap();
    let terminal_source_bytes = fs::read(&terminal_source_path).unwrap();
    let refusal = owner_fixture_block_on(physical_owner.command(
        gwt::project_runtime::events::OwnerCommand::RestoreSavedSession {
            id: physical_owner.pane_id("terminal-restore-refusal"),
            operation_id: "terminal-restore-refusal".into(),
            source_session_id: terminal_source.id.clone(),
            expected_source: Box::new(terminal_source),
            origin: gwt_agent::SessionLaunchOrigin::AutomaticRestore,
            cols: 120,
            rows: 32,
        },
    ))
    .expect("actual terminal Work restore refusal");
    assert_eq!(
        refusal["restore_refusal"]["code"], "fresh_session_required",
        "terminal Work must remain paused for fresh launch recovery: {refusal}"
    );
    assert_eq!(
        fs::read(&terminal_source_path).unwrap(),
        terminal_source_bytes,
        "FreshRequired retains the exact durable source for Monitor recovery"
    );
    let inventory = owner_fixture_block_on(
        physical_owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    assert!(inventory["panes"].as_array().unwrap().is_empty());
    assert!(inventory["pending"].as_array().unwrap().is_empty());
    assert!(inventory["reconciliation"].as_array().unwrap().is_empty());
    owner_fixture_block_on(physical_owner.shutdown());

    runtime.queue_startup_auto_resume_sessions(&HashSet::new());
    assert_eq!(
        runtime.pending_startup_auto_resume_sessions.len(),
        3,
        "the GUI queues routing drafts; the worker decides exact restore protection"
    );
    assert_eq!(runtime.tabs[0].workspace.persisted().windows.len(), 1);
    assert!(
        gwt_agent::Session::load(&runtime.sessions_dir.join("startup-terminal-holder.toml"))
            .unwrap()
            .restore_window_on_startup
    );
    let startup_worktrees = gwt::worktree_inventory::enumerate_worktrees(&repo, None)
        .expect("startup worktree inventory")
        .into_iter()
        .map(|entry| entry.path)
        .collect::<Vec<_>>();
    let trusted_worktree_dir =
        gwt::cli::trusted_store::trusted_dir_for_worktree(&protected_worktree)
            .expect("trusted worktree directory");
    let corrupt_owner_dir = trusted_worktree_dir
        .parent()
        .expect("repository trusted root")
        .join("execution-owners")
        .join("owner-999999");
    fs::create_dir_all(&corrupt_owner_dir).expect("create corrupt owner directory");
    fs::write(
        corrupt_owner_dir.join("generation-ledger.json"),
        b"{malformed owner ledger",
    )
    .expect("write corrupt owner ledger");

    let mut summary = None;
    let logs = capture_tracing_events(|| {
        summary = Some(runtime.reap_startup_defunct_active_generations(&startup_worktrees));
    });
    let summary = summary.expect("startup reaper summary");

    assert_eq!(
        summary.reaped, 3,
        "actual worker: reaped={}, protected={}, failures={}",
        summary.reaped, summary.protected, summary.failures
    );
    assert_eq!(
        summary.protected, 2,
        "only the two admissible selected holders remain protected"
    );
    assert_eq!(summary.failures, 1);
    assert!(logs.iter().any(|event| {
        event.level == Level::INFO
            && event.fields.get("message").map(String::as_str)
                == Some("startup Active generation reaper completed")
            && event.fields.contains_key("duration_ms")
    }));
    assert!(logs.iter().any(|event| {
        event.level == Level::WARN
            && event.fields.get("message").map(String::as_str)
                == Some("startup Active generation owner inspection failed closed")
    }));
    assert_eq!(
        gwt::cli::execution_state::load(&protected_worktree)
            .unwrap()
            .unwrap()
            .status,
        gwt::cli::execution_state::ExecutionControlStatus::Active
    );
    assert_eq!(
        gwt::cli::execution_state::load(&stale_worktree)
            .unwrap()
            .unwrap()
            .status,
        gwt::cli::execution_state::ExecutionControlStatus::Blocked
    );
    assert_eq!(
        gwt::cli::execution_state::load(&protected_unknown_worktree)
            .unwrap()
            .unwrap()
            .status,
        gwt::cli::execution_state::ExecutionControlStatus::Active
    );
    assert_eq!(
        gwt::cli::execution_state::load(&second_stale_worktree)
            .unwrap()
            .unwrap()
            .status,
        gwt::cli::execution_state::ExecutionControlStatus::Blocked
    );
    let observations =
        gwt::scheduler_worker::read_execution_observations(&repo, &[terminal_owner.number]);
    assert_eq!(
        observations[&terminal_owner.number].settlement,
        gwt::SchedulerExecutionSettlement::Interrupted,
        "unfinished delivery must reach the existing Monitor fresh-launch recovery"
    );
    let mut monitor = test_monitor(Default::default());
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: terminal_owner.number,
        title: "Interrupted update delivery".into(),
        labels: Vec::new(),
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::Ready,
        updated_at: None,
    });
    monitor.complete_active_launch_at(
        terminal_owner.number,
        "tab-repo::agent-terminal",
        "2026-10-15T00:00:00Z",
    );
    let now = "2026-10-15T00:05:00Z";
    let snapshot = runtime
        .scheduler_window_snapshot_for_tab("tab-repo", now)
        .unwrap();
    assert_eq!(
        snapshot.windows[0].issue_number,
        Some(terminal_owner.number)
    );
    assert_eq!(snapshot.windows[0].status, WindowProcessStatus::Stopped);
    assert!(snapshot.windows[0].monitor_owned);
    monitor.record_window_snapshot(snapshot);
    let recovered = monitor.reconcile_idle_windows(&observations, now);
    assert_eq!(recovered.requeued, vec![terminal_owner.number]);
    assert_eq!(
        monitor.inbox_item(terminal_owner.number).unwrap().state,
        gwt::MonitorInboxState::Queued
    );

    // The periodic reaper must preserve the same restore provenance across
    // queue drain and launch preparation, even before any PTY sidecar exists.
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            ..Default::default()
        },
    )
    .unwrap();
    let daemon = gwt::SchedulerAuthorityFence::current_process();
    let (_, _daemon_lease) =
        gwt::establish_scheduler_authority_fence(&prefs_path, &daemon, |_| false).unwrap();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    for phase in ["queued", "inflight", "released"] {
        if phase == "inflight" {
            for pending in std::mem::take(&mut runtime.pending_startup_auto_resume_sessions) {
                runtime.restore_launch_windows.insert(
                    format!("tab-repo::{}", pending.session.id),
                    Some(pending.session.id),
                );
            }
            assert!(runtime.pending_auto_resume_sources.is_empty());
        } else if phase == "released" {
            runtime.restore_launch_windows.clear();
        }
        // Advance the existing cadence deterministically, without wall time.
        super::super::scan_generation_reapers()
            .lock()
            .unwrap()
            .remove(&prefs_path);
        runtime
            .enqueue_scheduler_scan_worker(&repo, &prefs_path, "tab-repo", now, Vec::new(), None)
            .unwrap();
        let (root, prefs, at, outcome) = run_scheduled_scan_to_completion(&tasks, &recorded);
        super::super::wait_scan_generation_reaper(&prefs);
        runtime.complete_scheduled_scan_for_test(&root, &prefs, &at, outcome);
        assert_eq!(
            gwt::cli::execution_state::load(&protected_worktree)
                .unwrap()
                .unwrap()
                .status,
            if phase == "released" {
                gwt::cli::execution_state::ExecutionControlStatus::Blocked
            } else {
                gwt::cli::execution_state::ExecutionControlStatus::Active
            },
            "scan recovery must respect {phase} automatic restore provenance"
        );
        assert_eq!(
            gwt::cli::execution_state::load(&protected_unknown_worktree)
                .unwrap()
                .unwrap()
                .status,
            gwt::cli::execution_state::ExecutionControlStatus::Active,
            "missing exact identity remains fail-closed"
        );
        if phase == "inflight" {
            let (receipt, binding) = gwt::try_prepare_resume_producing_authority(
                &repo,
                "startup-protected-holder",
                true,
            )
            .expect("automatic restore must recover producing authority after the scan");
            assert_eq!(
                receipt.outcome,
                gwt::AgentExecutionContinuationOutcome::ReboundCurrent
            );
            assert!(receipt.validated);
            assert_eq!(binding.session_id, "startup-protected-holder");
            assert_eq!(binding.owner_kind, protected_owner.kind.as_str());
            assert_eq!(binding.owner_number, protected_owner.number);
        }
    }
}

/// Issue #4378 AC-1: bootstrap lists each project's worktrees once and hands
/// that inventory to the startup ingest. Issue #3777 AC-3 then consumes it on
/// the ingest worker, so what reaches the tao callback is the already
/// reconciled branch set — no second listing, and no listing on the GUI thread.
#[test]
fn bootstrap_hands_its_worktree_inventory_to_the_startup_ingest() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-repo"));
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.bootstrap();

    // The ingest event decides. The guard only ends a run in which the worker
    // finished without sending it.
    // test-hygiene: allow-wall-clock-deadline hang guard; the event decides the outcome
    let hang_guard = Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
    let local_branches = loop {
        let carried = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find_map(|event| match recorded_project_payload(event) {
                UserEvent::WorkEventsIngested { local_branches, .. } => {
                    Some(local_branches.clone())
                }
                _ => None,
            });
        if let Some(carried) = carried {
            break carried;
        }
        assert!(
            // test-hygiene: allow-wall-clock-deadline hang guard; the event decides the outcome
            Instant::now() < hang_guard,
            "the startup ingest worker finished without its event"
        );
        // test-hygiene: allow-short-duration polling completed ingest event; event arrival establishes ordering
        thread::sleep(Duration::from_millis(20));
    };
    let local_branches =
        local_branches.expect("the ingest worker must carry back the reconciled branch set");
    assert!(
        !local_branches.is_empty(),
        "the reconcile ran on the worker from the bootstrap listing: {local_branches:?}"
    );
}

/// Issue #4825: an old HOME layout must stop startup before canonical writers.
#[test]
fn bootstrap_refuses_legacy_workspace_layout_without_mutation() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let legacy_path =
        gwt_core::paths::gwt_project_dir_for_repo_path(&repo).join("workspace/current.json");
    let legacy = serde_json::to_vec(
        &gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo),
    )
    .unwrap();
    fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    fs::write(&legacy_path, &legacy).unwrap();
    let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-repo"));
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;

    runtime.bootstrap();

    let recorded = events.lock().unwrap();
    assert!(
        recorded.iter().any(|event| matches!(
            recorded_project_payload(event),
            UserEvent::WorkspaceStateLoadFailed { error, .. }
                if error.path == legacy_path && error.message.contains("v9.106.0")
        )),
        "startup must report the upgrade requirement"
    );
    assert!(
        !recorded.iter().any(|event| matches!(
            recorded_project_payload(event),
            UserEvent::WorkEventsIngested { .. }
        )),
        "legacy layouts must not enter startup ingest"
    );
    assert_eq!(fs::read(&legacy_path).unwrap(), legacy);
    let canonical = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&repo);
    assert!(!canonical.exists());
    assert!(!canonical.with_file_name("works.json").exists());
}

/// Issue #5116 AC-2: an ordinary ingest tick shares one worktree listing
/// between intake and reconcile, just as the startup path already does.
#[test]
fn work_events_ingest_tick_lists_worktrees_once() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let mut seed = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        "work-session-ingest-tick",
        gwt_core::timestamp::UtcTimestamp::now(),
    );
    seed.status_category = Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Active);
    seed.title = Some("existing tick work".to_string());
    gwt_core::workspace_projection::record_workspace_work_event(&repo, seed)
        .expect("seed existing work");
    let project_key = gwt_core::paths::resolve_project_scope(&repo).hash;
    let work_items_path = gwt_core::paths::gwt_workspace_work_items_path(&project_key);
    let state_path = gwt_core::paths::gwt_workspace_work_events_intake_state_path(&project_key);
    let projection_path = gwt_core::paths::gwt_workspace_projection_path(&project_key);
    let before = worktree_listings_on_this_thread();

    let (event, unfinished) = AppRuntime::prepare_work_events_ingest(
        repo,
        &work_items_path,
        &state_path,
        &projection_path,
        None,
    );

    assert!(matches!(
        event,
        Some(UserEvent::WorkEventsIngested {
            local_branches: Some(_),
            ..
        })
    ));
    assert!(!unfinished);
    assert_eq!(
        worktree_listings_on_this_thread() - before,
        1,
        "intake and reconcile must share the same tick's worktree listing"
    );

    // The grouped store writes index.json; state_path names its legacy file.
    // A failed next listing preserves existing bytes or an absent cursor.
    let intake_index_path = state_path.with_extension("").join("index.json");
    let work_items = fs::read(&work_items_path).ok();
    assert!(
        work_items.is_some(),
        "fixture must contain durable Work history"
    );
    let intake_state = fs::read(&intake_index_path).ok();
    let unavailable_repo = temp.path().join("not-a-repo");
    fs::create_dir_all(&unavailable_repo).expect("unavailable repository dir");
    let before = worktree_listings_on_this_thread();
    assert!(AppRuntime::prepare_work_events_ingest(
        unavailable_repo,
        &work_items_path,
        &state_path,
        &projection_path,
        None,
    )
    .0
    .is_none());
    assert_eq!(worktree_listings_on_this_thread() - before, 1);
    assert_eq!(fs::read(&work_items_path).ok(), work_items);
    assert_eq!(fs::read(&intake_index_path).ok(), intake_state);
}

/// Issue #4378 AC-1: bootstrap lists each project's worktrees once on the
/// startup path. The orphan intake prune plan used to list them a second time
/// on the GUI thread; the ingest and reconcile reuse is pinned above.
#[test]
fn bootstrap_lists_the_worktrees_once_on_the_startup_path() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-repo"));
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let before = worktree_listings_on_this_thread();

    runtime.bootstrap();

    assert_eq!(
        worktree_listings_on_this_thread() - before,
        1,
        "bootstrap must list the worktrees exactly once"
    );
}

/// Issue #4378 AC-2: bootstrap no longer runs the generation reaper on the
/// startup path. It runs on the blocking worker and reports back with an
/// event. Issues launch deliveries that arrive first wait for that
/// event, so a launch never races a generation the reaper is about to reap.
/// Issue #4804 AC-7: canvas-ready first must still wait for the reaper.
#[test]
fn bootstrap_runs_the_generation_reaper_off_the_startup_path() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = temp.path().join("worktrees").join("defunct-owner");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/defunct-owner",
            worktree.to_str().expect("worktree path"),
        ],
    );
    let tab = sample_project_tab("tab-repo", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-repo"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 4378,
    };
    seed_defunct_active_owner(
        &runtime.sessions_dir,
        &repo,
        &worktree,
        "work/defunct-owner",
        owner,
        "startup-off-loop-holder",
        gwt_agent::AgentStatus::Stopped,
    );
    let effective_status = || {
        gwt::cli::execution_state::load_generation_ledger(&worktree, owner)
            .expect("load ledger")
            .expect("ledger")
            .current_effective_status()
    };

    runtime.bootstrap();

    assert!(
        !runtime.scheduler_materializer_ready(),
        "the bootstrap reaper and canvas drain both precede materializer readiness"
    );
    assert_eq!(
        effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Active),
        "the reaper must not run synchronously inside bootstrap"
    );
    let delivery_id = "launch:startup-reaper-gate";
    runtime.scheduler_launch_deliveries.insert(
        delivery_id.to_string(),
        super::super::SchedulerLaunchDeliveryState::LaunchFailed {
            fresh_execution: None,
            retryable: true,
            message: "seeded so the replay settles without a launch".to_string(),
            session_mode: gwt_agent::SessionMode::Normal,
        },
    );
    let early = runtime.auto_launch_scheduler_delivery_events_for_project(
        &repo,
        owner.number,
        gwt::LinkedIssueKind::Issue,
        Some(delivery_id.to_string()),
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    assert!(
        early.is_empty(),
        "a launch delivery must wait for the startup reaper"
    );
    assert_eq!(
        runtime.deferred_scheduler_launches.as_ref().map(Vec::len),
        Some(1)
    );

    let queued = std::mem::take(
        &mut *tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    runtime.startup_auto_resume_ready_events();
    assert_eq!(
        runtime.deferred_scheduler_launches.as_ref().map(Vec::len),
        Some(1),
        "canvas-ready alone must retain the delivery while the reaper is pending"
    );
    assert!(!runtime.scheduler_materializer_ready());
    assert!(runtime.scheduler_launch_preparations.is_empty());
    // Keep any canvas-ready blocking work queued; only the bootstrap reaper
    // captured before the canvas event runs in this test.
    for task in queued {
        task();
    }

    assert_eq!(
        effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked),
        "the deferred reaper must still reap the defunct holder"
    );
    assert!(events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|event| matches!(
            recorded_project_payload(event),
            UserEvent::StartupGenerationReaperCompleted
        )));
    let released = runtime.handle_startup_generation_reaper_completed();
    assert!(
        runtime.deferred_scheduler_launches.is_none(),
        "reaper completion releases deliveries after canvas registration"
    );
    assert!(runtime.scheduler_materializer_ready());
    assert_eq!(released.iter().filter(|event| matches!(&event.event,
        BackendEvent::SchedulerToast { issue_number: Some(issue), message, .. }
            if *issue == owner.number && message == "seeded so the replay settles without a launch"
    )).count(), 1, "both startup conditions release the seeded delivery exactly once");
    assert!(runtime.scheduler_launch_queue.is_empty());
    assert!(
        runtime.scheduler_launch_preparations.is_empty(),
        "the settled delivery reports its existing failure without starting another launch"
    );
}

/// Issue #5876: startup readiness must precede scheduled claim/launch work.
#[test]
fn app_runtime_scheduled_monitor_waits_for_canvas() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab(
        "tab-1",
        "Startup",
        temp.path().to_path_buf(),
        ProjectKind::Git,
        &[],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.deferred_scheduler_launches = Some(Vec::new());
    let now = "2026-10-23T00:00:00Z";

    assert!(runtime.scheduler_scheduled_tick_events_at(now).is_empty());
    assert!(
        tasks.lock().unwrap().is_empty(),
        "an unready canvas must not start a scan that can claim or expire launches"
    );
    assert!(runtime
        .project_states
        .values()
        .all(|state| state.scheduler_scheduled_scans_in_flight.is_empty()));

    runtime.deferred_scheduler_launches = None;
    runtime.scheduler_scheduled_tick_events_at(now);
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "canvas readiness must resume the normal scheduled worker"
    );
}

/// The Project Manager's own notice says that it starts a new conversation and
/// why. The same refusal is not told a second time as a failed restore.
#[test]
fn a_refused_conversation_of_the_project_manager_is_told_once() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let refused = "Cannot resume Claude Code without the original conversation account.";
    let told = |worktree: &Path, error: &str| {
        let session = gwt_agent::Session::new(worktree, "", gwt_agent::AgentId::ClaudeCode);
        runtime
            .restore_launch_failure_notification_events(
                "tab-1",
                &session,
                super::super::startup::RestoreOrigin::Automatic,
                true,
                error.into(),
            )
            .len()
    };
    let pm = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(&pm).unwrap();
    assert_eq!(told(&pm, refused), 0);
    assert_eq!(told(&pm, "The runner is not installed."), 1);
    assert_eq!(told(&repo, refused), 1, "nobody else tells it for a task");
}
