//! Execution control Stop gate (SPEC-3248 P8a, T-108/T-109, AS-30).
//!
//! When an Execution launch materialized an active Execution Control Record
//! for the current session, Stop stays blocked until the session settles the
//! execution through `execution.complete`, `execution.blocked`, or
//! `build.complete`. The gate reads the launch-written record and covers
//! executions that never called `build.start` (FR-034).
//! A current Monitor wait permits idle without settling the active execution;
//! the admission watchdog can then resume the same Session.
//!
//! Existing Stop contracts hold: `stop_hook_active` short-circuits (one
//! forced continuation per cycle), parse/IO errors warn and fail open, missing
//! records stay silent (pre-P8a worktrees and unlinked launches are unchanged),
//! another session's record stays silent (FR-014t), and intake lanes are excluded —
//! they own no execution and have their own completion gate.

use std::path::Path;

use super::{envelope::stop_hook_active_from, HookOutput};
use crate::cli::execution_state::{self, ExecutionControlStatus};

pub fn handle_with_input(
    worktree: &Path,
    input: &str,
    current_session: Option<&str>,
) -> HookOutput {
    if stop_hook_active_from(input) {
        return HookOutput::Silent;
    }
    let resolved = gwt_core::paths::resolve_current_worktree_root(worktree);
    let record = match execution_state::load(&resolved) {
        Ok(Some(record)) => record,
        // No record: pre-P8a worktree or unlinked launch — unchanged.
        Ok(None) => return HookOutput::Silent,
        Err(error) => {
            tracing::warn!(%error, "execution control record is unreadable");
            return HookOutput::system_message(format!(
                "Warning: Execution control record is unreadable ({error}). Stop is not blocked by this infrastructure failure."
            ));
        }
    };
    // P9a (T-122): invalid integrity must not release the gate. The loader
    // also uses this result for missing/stale generation authority, so the
    // observation alone cannot prove that a record was manually edited.
    if !execution_state::integrity_ok(&record) {
        let repair = execution_state::integrity_repair_guidance(record.status);
        return HookOutput::stop_block(format!(
            "Execution control record failed integrity validation in this Stop observation. \
             Run JSON operation `execution.status` for the canonical diagnosis and follow its \
             `available_recoveries` / `recovery_probes`. Only use a recovery advertised there. \
             If `execution.repair` returns `execution_repair_not_corrupt`, current authority is not corrupt: \
             re-run `execution.status` and recheck Stop. When status advertises `execution.repair`: {repair}",
        ));
    }
    // Settlement requires GWT_SESSION_ID; a session without one (a bare,
    // non-gwt-launched agent in the worktree) could never satisfy the gate,
    // so blocking it would be an unsatisfiable trap — stay silent.
    let Some(current) = current_session else {
        return HookOutput::Silent;
    };
    if current.trim() != record.primary_session_id {
        return HookOutput::Silent;
    }
    if record.status != ExecutionControlStatus::Active {
        return HookOutput::Silent;
    }
    if may_pause(&resolved, Some(current), Some(record.owner_number)) {
        return HookOutput::Silent;
    }
    // SPEC #3248 FR-243: a trusted No Action is a successful non-delivery
    // terminal outcome, so it releases Stop like a settlement does — but it is
    // neither Completed nor Blocked, and the record stays Active. The lookup
    // fails closed: it is bound to this session, requires an integrity-valid
    // audit, and requires that audit to quote this exact predecessor record,
    // so a stale or edited one releases nothing.
    if let Some(audit) =
        crate::cli::delivered_owner::trusted_no_action_for_session(&resolved, current.trim())
    {
        super::diagnostics::record_stop_gate_decision(
            &resolved,
            serde_json::json!({
                "message": "Stop released by a trusted No Action: the owner was already delivered and there was no source work to settle",
                "gate": "execution-control-stop-check",
                "issue": 4545,
                "session_id": current.trim(),
                "owner": format!(
                    "{kind} #{number}",
                    kind = audit.owner_kind.as_str(),
                    number = audit.owner_number
                ),
                "reason": audit.reason,
            }),
        );
        return HookOutput::Silent;
    }

    let owner = format!(
        "{kind} #{number}",
        kind = record.owner_kind.as_str(),
        number = record.owner_number
    );
    HookOutput::stop_block(format!(
        "Execution for {owner} is still active (execution control record, entrypoint {entrypoint}).\n\
         Continue the execution workflow until the owner's scope is implemented, verified, and handed off. Settle the execution before stopping:\n\
         - done and verified: run JSON operation `execution.complete` (a successful `build.complete` with `params.spec:<n>` also settles it for gwt-execute flows), or\n\
         - blocked by the environment or missing verification: run JSON operation `execution.blocked` with a non-empty `params.reason` and optional `params.missing_verification`. Blocked is not done — report the blocker.\n\
         - already delivered with nothing to produce: run JSON operation `execution.no_action` with a non-empty `params.reason`. It succeeds only when the base already contains this worktree's whole source state, and it is not Blocked — a delivered owner is not a blocker.\n\
         Do not settle as complete without the verification evidence the owner requires.",
        entrypoint = record.entrypoint,
    ))
}

/// Whether the producing Stop gates let this Session end its turn with its work
/// open: it declared a wait, the user asked it to pause, it asked something and
/// waits for the answer, or it was asked to save and end. Answer and request
/// reach only an agent whose turn has ended.
pub(super) fn may_pause(
    worktree: &Path,
    current_session: Option<&str>,
    expected_owner: Option<u64>,
) -> bool {
    active_monitor_wait(worktree, current_session, expected_owner)
        || current_session.is_some_and(|session| {
            let root = gwt_core::paths::resolve_current_worktree_root(worktree);
            crate::cli::action_obligation::paused_since(&root, session.trim()).is_some()
        })
        || current_session.is_some_and(crate::conversation_renewal::save_request_waits)
        || current_session.is_some_and(|session| waits_for_an_answer(worktree, session))
}

/// An unreadable queue holds nothing open: the Stop gate then says what it said
/// before.
fn waits_for_an_answer(worktree: &Path, session: &str) -> bool {
    gwt_core::decision_queue::session_waits(worktree, session.trim()).unwrap_or(false)
}

/// Temporarily release producing Stop gates for the owning Session's declared
/// wait. Only a definitely absent daemon permits the durable prefs fallback;
/// an unreadable/live projection must never revive a stale declaration.
pub(super) fn active_monitor_wait(
    worktree: &Path,
    current_session: Option<&str>,
    expected_owner: Option<u64>,
) -> bool {
    let Some(session) = current_session.map(str::trim).filter(|id| !id.is_empty()) else {
        return false;
    };
    let resolved = gwt_core::paths::resolve_current_worktree_root(worktree);
    let Ok(Some(record)) = execution_state::load(&resolved) else {
        return false;
    };
    if record.status != ExecutionControlStatus::Active
        || record.primary_session_id != session
        || expected_owner.is_some_and(|owner| owner != record.owner_number)
        || !execution_state::integrity_ok(&record)
    {
        return false;
    }
    let owner = record.owner_number;
    let now = gwt_core::timestamp::UtcTimestamp::now();
    match crate::daemon_publisher::read_scheduler_status(&resolved) {
        Ok(Some(value)) => {
            let Ok(status) = serde_json::from_value::<crate::SchedulerAgentStatus>(value) else {
                return false;
            };
            status.active_launches.contains(&owner)
                && status.inbox.iter().any(|row| {
                    row.issue_number == owner
                        && row.waiting.as_ref().is_some_and(|wait| {
                            wait.in_force
                                && wait.invalidated.is_none()
                                && wait_subject_is_current(
                                    &resolved,
                                    session,
                                    owner,
                                    wait.wait_control.as_ref(),
                                )
                                && gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
                                    &wait.expires_at,
                                )
                                .is_ok_and(|expires| expires > now)
                        })
                })
        }
        Ok(None) => {
            let path = crate::scheduler_prefs_path_for_repo_path(&resolved);
            let Ok(prefs) = crate::load_scheduler_prefs(&path) else {
                return false;
            };
            let monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
            monitor.active_issue_numbers().contains(&owner)
                && wait_subject_is_current(
                    &resolved,
                    session,
                    owner,
                    monitor
                        .autonomous_record(owner)
                        .and_then(|record| record.wait_control.as_ref()),
                )
                && monitor.autonomous_wait(owner).is_some_and(|wait| {
                    crate::scheduler::wait_declaration_in_force(wait, &now.to_rfc3339())
                })
        }
        Err(_) => false,
    }
}

fn wait_subject_is_current(
    project_root: &Path,
    session: &str,
    owner: u64,
    control: Option<&crate::scheduler::SchedulerWaitControl>,
) -> bool {
    let Some(control) = control else {
        return true;
    };
    if control.ended
        || control.subject.execution_identity.session_id != session
        || control
            .subject
            .execution_identity
            .execution_binding
            .owner_number
            != owner
        || control.subject.execution_identity.linked_issue_number != Some(owner)
        || dunce::canonicalize(&control.subject.execution_identity.worktree_path)
            .ok()
            .as_deref()
            != Some(project_root)
    {
        return false;
    }
    execution_state::with_wait_subject_leases(
        project_root,
        std::slice::from_ref(&control.subject),
        |live, _| Ok(live.contains(&control.subject)),
    )
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::execution_state::{
        materialize_at_launch, settle, ExecutionOwnerKind, ExecutionSettlement,
    };

    fn mk_worktree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        dir
    }

    #[test]
    fn typed_monitor_wait_requires_the_same_owner_session_and_native_runtime() {
        use crate::cli::daemon::transport::IpcListener;
        use gwt_core::daemon::{
            persist_endpoint, ClientFrame, DaemonEndpoint, DaemonFrame, DaemonStatus,
            IpcHandshakeRequest, IpcHandshakeResponse, RuntimeScope, RuntimeTarget,
            DAEMON_PROTOCOL_VERSION,
        };
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = gwt_core::test_support::socket_tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let (session, mut monitor, now) =
            crate::scheduler_worker::tests::issue_3809_bound_activity_fixture(repo.path());
        let subject = execution_state::capture_current_wait_subject(repo.path(), 3809)
            .unwrap()
            .unwrap();
        assert!(monitor.apply_autonomous_wait_subject(3809, &subject));
        monitor.declare_autonomous_wait(3809, "CI", "checks finish", &now);
        let path = crate::scheduler_prefs_path_for_repo_path(repo.path());
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        assert!(active_monitor_wait(
            repo.path(),
            Some(&session.id),
            Some(3809)
        ));
        let control = monitor
            .autonomous_record(3809)
            .unwrap()
            .wait_control
            .clone()
            .unwrap();
        assert!(!wait_subject_is_current(
            repo.path(),
            &session.id,
            3810,
            Some(&control)
        ));
        assert!(!wait_subject_is_current(
            repo.path(),
            "successor",
            3809,
            Some(&control)
        ));
        let mut ended = control.clone();
        ended.ended = true;
        assert!(!wait_subject_is_current(
            repo.path(),
            &session.id,
            3809,
            Some(&ended)
        ));
        let mut replaced = control;
        replaced.subject.runtime_incarnation += 1;
        assert!(!wait_subject_is_current(
            repo.path(),
            &session.id,
            3809,
            Some(&replaced)
        ));

        let status = monitor.agent_status();
        let mut ended_status = status.clone();
        let waiting = ended_status
            .inbox
            .iter_mut()
            .find(|row| row.issue_number == 3809)
            .unwrap()
            .waiting
            .as_mut()
            .unwrap();
        // Preserve a stale in-force projection so only the reader's subject
        // validation can reject the ended control.
        assert!(waiting.in_force);
        waiting.wait_control.as_mut().unwrap().ended = true;
        let scope = RuntimeScope::from_project_root(repo.path(), RuntimeTarget::Host).unwrap();
        let bind = home.path().join("stop-wait.sock").display().to_string();
        #[cfg(windows)]
        let bind = gwt_core::daemon::windows_pipe_name_for(&bind);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut listener = {
            let _entered = runtime.enter();
            IpcListener::bind(gwt_core::test_support::checked_socket_path(Path::new(
                &bind,
            )))
            .unwrap()
        };
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            bind,
            "stop-wait-token".into(),
            "test-daemon".into(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .unwrap();
        let server = std::thread::spawn(move || {
            runtime.block_on(async move {
                // test-hygiene: allow-wall-clock-deadline Hang guard for the real IPC fixture server; assertions use response events, not elapsed time.
                tokio::time::timeout(std::time::Duration::from_secs(10), async move {
                    for status in [status, ended_status] {
                        let stream = listener.accept().await.unwrap();
                        let (reader, mut writer) = stream.into_split();
                        let mut reader = BufReader::new(reader);
                        let mut line = String::new();
                        reader.read_line(&mut line).await.unwrap();
                        let handshake: IpcHandshakeRequest =
                            serde_json::from_str(line.trim()).unwrap();
                        assert_eq!(handshake.scope, scope);
                        let handshake = IpcHandshakeResponse {
                            protocol_version: DAEMON_PROTOCOL_VERSION,
                            daemon_version: "test-daemon".into(),
                            accepted: true,
                            rejection_reason: None,
                        };
                        let mut response = serde_json::to_vec(&handshake).unwrap();
                        response.push(b'\n');
                        writer.write_all(&response).await.unwrap();
                        line.clear();
                        reader.read_line(&mut line).await.unwrap();
                        assert!(matches!(
                            serde_json::from_str::<ClientFrame>(line.trim()).unwrap(),
                            ClientFrame::Status
                        ));
                        let response = DaemonFrame::Status(DaemonStatus {
                            protocol_version: DAEMON_PROTOCOL_VERSION,
                            daemon_version: "test-daemon".into(),
                            uptime_seconds: 0,
                            broadcast_channels: 0,
                            connections: 1,
                            scheduler: Some(serde_json::to_value(status).unwrap()),
                        });
                        let mut response = serde_json::to_vec(&response).unwrap();
                        response.push(b'\n');
                        writer.write_all(&response).await.unwrap();
                    }
                })
                .await
                .expect("Stop wait status daemon hang guard")
            });
        });
        let observed = [
            active_monitor_wait(repo.path(), Some(&session.id), Some(3809)),
            active_monitor_wait(repo.path(), Some(&session.id), Some(3809)),
        ];
        server.join().unwrap();
        assert_eq!(observed, [true, false]);
    }

    // T-108: an active launch-written record blocks Stop even though
    // build.start was never called.
    #[test]
    fn active_record_blocks_stop_without_skill_state() {
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            42,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();

        let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
        let HookOutput::StopBlock { reason } = output else {
            panic!("expected StopBlock, got {output:?}");
        };
        assert!(reason.contains("issue #42"), "{reason}");
        assert!(reason.contains("execution.complete"), "{reason}");
        assert!(reason.contains("execution.blocked"), "{reason}");
        assert!(reason.contains("build.complete"), "{reason}");
    }

    /// decision-queue AC-022: an agent that asked may end its turn, as its
    /// guidance says. Before, this gate sent it back to work each time.
    #[test]
    fn an_agent_that_asked_may_end_its_turn_until_it_is_answered() {
        use gwt_core::decision_queue as queue;
        let (_home_guard, _home, dir) = delivered_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            42,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        let stop = || handle_with_input(dir.path(), "{}", Some("sess-1"));
        assert!(matches!(stop(), HookOutput::StopBlock { .. }));

        let ask = |session: &str| {
            let text = |value: &str| Some(value.to_string());
            queue::register(
                dir.path(),
                &queue::Registration {
                    issue: Some(42),
                    kind: text("technical"),
                    target: text(session),
                    question: text("Which word?"),
                    materials: text("The task names none."),
                    session_id: text(session),
                    ..Default::default()
                },
            )
            .unwrap()
            .item
        };
        ask("another-session");
        assert!(matches!(stop(), HookOutput::StopBlock { .. }));
        let asked = ask("sess-1");
        assert!(matches!(stop(), HookOutput::Silent));

        queue::answer(dir.path(), &asked.id, "bye", queue::AnsweredBy::Pm).unwrap();
        for pending in queue::pending_deliveries(dir.path()).unwrap() {
            queue::mark_delivered(dir.path(), &asked.id, &pending.waiter, pending.news).unwrap();
        }
        assert!(matches!(stop(), HookOutput::StopBlock { .. }));
    }

    // SPEC #3590 AC-T2-1/2: waiting suspends every producing Stop path,
    // including PR reminders, without settling any of their state.
    #[test]
    fn monitor_wait_preserves_stop_obligations_until_cleared_expired_or_invalidated() {
        use crate::cli::action_obligation::{self, ObligationKind};
        use gwt_core::skill_state::{self, SkillState};

        let (_home_guard, _home, dir) = delivered_worktree();
        let worktree = dir.path();
        materialize_at_launch(
            worktree,
            ExecutionOwnerKind::Spec,
            3590,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        skill_state::save(
            worktree,
            "build-spec",
            &SkillState {
                conversation_id: None,
                start_evidence: None,
                active: true,
                owner_spec: Some(3590),
                started_at: gwt_core::timestamp::UtcTimestamp::now(),
                phase: Some("verify".into()),
                session_id: "sess-1".into(),
            },
        )
        .unwrap();
        for prompt in ["バグを修正して", "PR を作成して"] {
            assert!(action_obligation::mark_from_prompt(worktree, "sess-1", prompt).unwrap());
        }
        assert_eq!(
            action_obligation::open_kinds(worktree, "sess-1"),
            vec![ObligationKind::Implementation, ObligationKind::Pr]
        );

        let check = |silent| {
            let execution = execution_state::load(worktree).unwrap();
            let build = skill_state::load(worktree, "build-spec").unwrap();
            let obligations = action_obligation::load(worktree).unwrap();
            for (name, output) in [
                (
                    "build",
                    super::super::skill_build_spec_stop_check::handle_with_input(
                        worktree,
                        "{}",
                        Some("sess-1"),
                    ),
                ),
                (
                    "execution",
                    handle_with_input(worktree, "{}", Some("sess-1")),
                ),
                (
                    "P11 / PR",
                    super::super::action_obligation_stop_check::handle_with_input(
                        worktree,
                        "{}",
                        Some("sess-1"),
                    ),
                ),
            ] {
                if silent {
                    assert_eq!(output, HookOutput::Silent, "{name}");
                } else {
                    assert!(
                        matches!(output, HookOutput::StopBlock { .. }),
                        "{name}: {output:?}"
                    );
                }
            }
            assert_eq!(execution_state::load(worktree).unwrap(), execution);
            assert_eq!(skill_state::load(worktree, "build-spec").unwrap(), build);
            assert_eq!(action_obligation::load(worktree).unwrap(), obligations);
        };
        check(false);
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.complete_active_launch(3590, "tab::sess-1");
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(worktree);
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        monitor.declare_autonomous_wait(3590, "CI pending", "CI finishes", &now);
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        check(true);

        // Isolate PR so an implementation obligation cannot mask a PR regression.
        action_obligation::settle_kinds_best_effort(
            worktree,
            "sess-1",
            &[ObligationKind::Implementation],
            "verify.run acceptance fixture",
        );
        assert_eq!(
            action_obligation::open_kinds(worktree, "sess-1"),
            vec![ObligationKind::Pr]
        );
        check(true);
        monitor.clear_autonomous_wait(3590, &now);
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        check(false);

        // Advance the stored anchor instead of sleeping through the wait cap.
        let expired =
            (gwt_core::timestamp::UtcTimestamp::now() - time::Duration::hours(4)).to_rfc3339();
        monitor.declare_autonomous_wait(3590, "CI pending", "CI finishes", &expired);
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        check(false);

        monitor.clear_autonomous_wait(3590, &now);
        monitor.declare_autonomous_wait(3590, "CI pending", "CI finishes", &now);
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        check(true);
        monitor.invalidate_autonomous_wait(3590, "pm", "CI finished", &now);
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        check(false);
    }

    // Settlement (completed or blocked) passes Stop.
    #[test]
    fn settled_record_passes_stop() {
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Spec,
            3248,
            "sess-1",
            "launch",
            false,
        )
        .unwrap();
        settle(dir.path(), "sess-1", ExecutionSettlement::Completed).unwrap();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent
        );

        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Spec,
            3248,
            "sess-1",
            "launch",
            false,
        )
        .unwrap();
        settle(
            dir.path(),
            "sess-1",
            ExecutionSettlement::Blocked {
                reason: "runner unavailable".to_string(),
                missing_verification: None,
            },
        )
        .unwrap();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent,
            "terminal blocked settlement must pass Stop (blocked is reported, not looped)"
        );
    }

    // FR-026: malformed records warn without blocking; missing records stay silent.
    #[test]
    fn missing_record_stays_silent_and_malformed_record_warns_without_blocking_stop() {
        use gwt_core::test_support::{ScopedEnvVar, ScopedGwtHome};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_agent::GWT_SESSION_ID_ENV,
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "CODEX_THREAD_ID",
        ]
        .map(ScopedEnvVar::unset);
        let dir = mk_worktree();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent
        );
        let path = crate::cli::execution_state::state_path(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
        let HookOutput::SystemMessage(message) = output else {
            panic!("malformed record must warn without blocking Stop: {output:?}");
        };
        assert!(message.contains("Warning:"), "{message}");
        assert!(message.contains("Execution control record"), "{message}");
        assert!(message.contains("not blocked"), "{message}");

        let output = super::super::event_dispatcher::handle_with_input(
            "Stop",
            "{}",
            dir.path(),
            Some("sess-1"),
        )
        .expect("public Stop hook");
        let HookOutput::SystemMessage(public_message) = output else {
            panic!("public Stop must retain the warning: {output:?}");
        };
        assert!(public_message.contains(&message), "{public_message}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
    }

    #[test]
    fn stop_hook_active_and_session_mismatch_stay_silent() {
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            7,
            "sess-1",
            "launch",
            false,
        )
        .unwrap();
        assert_eq!(
            handle_with_input(dir.path(), r#"{"stop_hook_active":true}"#, Some("sess-1")),
            HookOutput::Silent
        );
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("another-session")),
            HookOutput::Silent
        );
        // Review follow-up: a session without GWT_SESSION_ID can never settle
        // the record — blocking it would be an unsatisfiable trap.
        assert_eq!(
            handle_with_input(dir.path(), "{}", None),
            HookOutput::Silent
        );
    }

    // T-122: a tampered record blocks Stop with the repair path. Repeated
    // blocks stay identical — the retired self-improvement capture note
    // (T-124) must not reappear in the reason (AC-R4).
    #[test]
    fn tampered_record_block_reports_repair_guidance_without_capture_note() {
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Spec,
            3248,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        let path = crate::cli::execution_state::state_path(dir.path());
        let tampered = std::fs::read_to_string(&path)
            .unwrap()
            .replace("$gwt-execute", "$gwt-forged");
        std::fs::write(&path, tampered).unwrap();

        for _ in 0..2 {
            let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
            let HookOutput::StopBlock { reason } = output else {
                panic!("expected StopBlock, got {output:?}");
            };
            assert!(reason.contains("integrity validation"), "{reason}");
            assert!(reason.contains("execution.repair"), "{reason}");
            assert!(reason.contains("quarantines"), "{reason}");
            assert!(reason.contains("execution.status"), "{reason}");
            assert!(reason.contains("available_recoveries"), "{reason}");
            assert!(reason.contains("recovery_probes"), "{reason}");
            assert!(reason.contains("execution_repair_not_corrupt"), "{reason}");
            assert!(
                reason.contains("current authority is not corrupt"),
                "{reason}"
            );
            assert!(
                !reason.contains("edited outside the canonical operations"),
                "{reason}"
            );
            assert!(!reason.contains("Self-improvement"), "{reason}");
        }
    }

    #[test]
    fn tampered_terminal_record_routes_to_fresh_launch_not_adopt() {
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            42,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        settle(
            dir.path(),
            "sess-1",
            ExecutionSettlement::Blocked {
                reason: "temporary dependency".to_string(),
                missing_verification: None,
            },
        )
        .unwrap();
        let path = crate::cli::execution_state::state_path(dir.path());
        let tampered = std::fs::read_to_string(&path)
            .unwrap()
            .replace("temporary dependency", "forged dependency");
        std::fs::write(&path, tampered).unwrap();

        let HookOutput::StopBlock { reason } = handle_with_input(dir.path(), "{}", Some("sess-1"))
        else {
            panic!("expected StopBlock");
        };
        assert!(reason.contains("execution.repair"), "{reason}");
        assert!(reason.contains("quarantines"), "{reason}");
        assert!(
            !reason.contains("Repair it with JSON operation `execution.adopt`"),
            "{reason}"
        );
    }

    /// A delivered worktree: a git repo whose `origin/develop` already
    /// contains its whole source state, plus a machine-local gwt home so the
    /// No Action audit lands in a trusted store this test owns.
    fn delivered_worktree() -> (
        gwt_core::test_support::ScopedGwtHome,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        let home = tempfile::tempdir().unwrap();
        let guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        for args in [
            vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
            vec!["checkout", "-q", "-b", "work/issue-3290"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(dir.path())
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        (guard, home, dir)
    }

    // AC-4 / FR-243: a trusted No Action releases Stop as a successful
    // non-delivery. The projection settles so that every reader — including
    // one that predates `execution.no_action` (Issue #4590) — sees a settled
    // execution, while the audit keeps it a non-delivery: no blocker, and no
    // verification evidence claiming a delivery.
    #[test]
    fn trusted_no_action_releases_stop_without_blocking_or_claiming_evidence() {
        let (_home_guard, _home, dir) = delivered_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            3290,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        assert!(
            matches!(
                handle_with_input(dir.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "the active record gates Stop before the No Action"
        );

        crate::cli::delivered_owner::record_no_action(
            dir.path(),
            "sess-1",
            "owner #3290 was delivered in PR #3328",
        )
        .unwrap();

        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent,
            "a trusted No Action is a successful non-delivery terminal outcome"
        );
        let record = crate::cli::execution_state::load(dir.path())
            .unwrap()
            .unwrap();
        assert!(
            record.blocked_reason.is_none(),
            "a delivered owner is never a blocker"
        );
        assert!(
            record.completion_evidence.is_none(),
            "No Action never claims the verification evidence of a delivery"
        );
        assert!(
            crate::cli::delivered_owner::trusted_no_action_for_session(dir.path(), "sess-1")
                .is_some(),
            "the audit is what tells this settlement from a delivery"
        );
    }

    // AC-4: the release is fail-closed. A hand-written audit settles nothing —
    // only the canonical operation, which proves the zero source surface
    // first, can release the gate.
    #[test]
    fn a_hand_written_no_action_audit_does_not_release_the_gate() {
        let (_home_guard, _home, dir) = delivered_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            3290,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::delivered_owner::record_no_action(dir.path(), "sess-1", "already delivered")
            .unwrap();

        // Another session holds no authority over this record, so its own
        // lookup stays empty (FR-014t) — the audit never crosses sessions.
        assert!(
            crate::cli::delivered_owner::trusted_no_action_for_session(dir.path(), "sess-2")
                .is_none()
        );

        // Replay the same audit against a fresh, unsettled generation: the
        // audit is byte-for-byte the one the canonical operation wrote, and it
        // still releases nothing, because it is bound to the generation it
        // settled.
        let bytes = serde_json::to_vec_pretty(
            &crate::cli::delivered_owner::load_audit(dir.path())
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let (_home_guard, _home, fresh) = delivered_worktree();
        materialize_at_launch(
            fresh.path(),
            ExecutionOwnerKind::Issue,
            3290,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::trusted_store::write(
            fresh.path(),
            crate::cli::delivered_owner::NO_ACTION_AUDIT_FILE,
            &bytes,
        )
        .unwrap();
        std::fs::write(
            crate::cli::delivered_owner::audit_mirror_path(fresh.path()),
            &bytes,
        )
        .unwrap();

        assert!(
            crate::cli::delivered_owner::trusted_no_action_for_session(fresh.path(), "sess-1")
                .is_none(),
            "an audit from another generation is no audit at all"
        );
        assert!(
            matches!(
                handle_with_input(fresh.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "a planted audit must not release the gate"
        );
    }

    // Issue #4590 AC-1/AC-4: a reader that knows nothing about
    // `execution.no_action` must not block an execution that settled as No
    // Action. Such a reader never opens the audit — it only knows the
    // Execution Control Record — so the test evaluates the gate with the
    // audit removed from both of its locations.
    #[test]
    fn a_no_action_blind_reader_does_not_block_a_settled_no_action() {
        let (_home_guard, _home, dir) = delivered_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            3290,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::delivered_owner::record_no_action(
            dir.path(),
            "sess-1",
            "owner #3290 was delivered in PR #3328",
        )
        .unwrap();

        // The shipped generation that raised #4590 has no No Action audit to
        // read: it predates the file entirely.
        let trusted_audit = crate::cli::trusted_store::trusted_dir_for_worktree(dir.path())
            .unwrap()
            .join(crate::cli::delivered_owner::NO_ACTION_AUDIT_FILE);
        std::fs::remove_file(&trusted_audit).unwrap();
        std::fs::remove_file(crate::cli::delivered_owner::audit_mirror_path(dir.path())).unwrap();
        assert!(
            crate::cli::delivered_owner::load_audit(dir.path())
                .unwrap()
                .is_none(),
            "the No Action audit is invisible to this reader"
        );

        let record = crate::cli::execution_state::load(dir.path())
            .unwrap()
            .unwrap();
        assert_ne!(
            record.status,
            ExecutionControlStatus::Active,
            "a settled No Action must not read as an unsettled execution"
        );
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent,
            "an execution.no_action-blind Stop gate must not block a settled No Action"
        );
    }

    // AC-4: the block names the No Action route, so a session parked on a
    // delivered owner can find the exit that is not `execution.blocked`.
    #[test]
    fn the_block_names_the_no_action_route() {
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            3290,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        let HookOutput::StopBlock { reason } = handle_with_input(dir.path(), "{}", Some("sess-1"))
        else {
            panic!("expected StopBlock");
        };
        assert!(reason.contains("execution.no_action"), "{reason}");
    }

    // SPEC #3245 FR-007: the former intake-lane exclusion is gone — a
    // launch-written record gates Stop uniformly in every worktree.
    #[test]
    fn former_intake_worktree_gates_like_any_other() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = mk_worktree();
        materialize_at_launch(
            dir.path(),
            ExecutionOwnerKind::Issue,
            7,
            "sess-1",
            "launch",
            false,
        )
        .unwrap();
        assert!(
            matches!(
                handle_with_input(dir.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "the execution control record gates uniformly after the lane removal"
        );
    }
}
