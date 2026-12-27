//! An agent that the end of gwt cut off at its work is told to go on when its
//! conversation is opened again (agent-interruption-lifecycle FR-076). Without
//! it the agent waits at its prompt until the Project Manager looks around,
//! and for good when the Project Manager cannot.
use std::path::Path;

use gwt_agent::{LaunchConfig, LaunchRoute, SessionLaunchOrigin, SessionMode};
use gwt_core::timestamp::UtcTimestamp;

use super::installation::OwnerSavedSessionRestore;

const GO_ON: &str = "[gwt] gwt ended while you worked, and has opened this conversation again. Go on where it stopped, and do not repeat what is done.";

/// The words are a part of the start itself, so one start says them once, and
/// nobody else can have spoken to the new process before.
pub(super) fn words_after_the_end_of_gwt(
    root: &Path,
    restore: &OwnerSavedSessionRestore,
    config: &LaunchConfig,
) -> Option<String> {
    let source = &restore.source;
    let issue = config.linked_issue_number?;
    let task_opened_again = restore.origin == SessionLaunchOrigin::AutomaticRestore
        && restore.account_switch.is_none()
        && !source.review_dispatch
        && source.launch_route == LaunchRoute::Autonomous
        && config.session_mode == SessionMode::Resume;
    // A window that waited for an answer, for a limit or for a sign-in says so,
    // also when the last hook was from inside a turn.
    let at_work = source.cut_off_at_work()
        && restore.placeholders.iter().any(|row| {
            row.session_id.as_deref() == Some(source.id.as_str())
                && row.status == crate::WindowProcessStatus::Running
        });
    if !task_opened_again || !at_work {
        return None;
    }
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root)).ok()?;
    let now = UtcTimestamp::now();
    let at_limit = prefs
        .provider_quota_holds
        .get(source.agent_id.command())
        .is_some_and(|until| UtcTimestamp::parse_rfc3339(until).is_none_or(|until| until > now));
    let stopping = prefs.task_stops.contains_key(&issue)
        || prefs
            .monitor_runtime_stop_requests
            .iter()
            .any(|stop| stop.session_id == source.id);
    (prefs.enabled && prefs.autonomous_mode && !at_limit && !stopping).then(|| GO_ON.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WindowProcessStatus;
    use gwt_agent::AgentStatus;

    const ISSUE: u64 = 7;

    struct Seat {
        root: tempfile::TempDir,
        restore: OwnerSavedSessionRestore,
        config: LaunchConfig,
        prefs: crate::SchedulerPrefs,
    }

    impl Seat {
        /// gwt ended while the agent ran a tool for its task.
        fn cut_off() -> Self {
            let root = tempfile::tempdir().unwrap();
            let mut source = gwt_agent::Session::new(
                root.path(),
                "work/issue-7",
                gwt_agent::AgentId::ClaudeCode,
            );
            source.launch_route = LaunchRoute::Autonomous;
            source.linked_issue_number = Some(ISSUE);
            source.agent_session_id = Some("conversation".into());
            source.restore_window_on_startup = true;
            source.record_completed_stop();
            source.record_hook_event("UserPromptSubmit");
            source.record_hook_event("PreToolUse");
            source.update_status(AgentStatus::Stopped);
            let row = serde_json::from_value(serde_json::json!({
                "id": "agent-1", "title": "Claude Code", "preset": "agent",
                "geometry": {"x": 0.0, "y": 0.0, "width": 600.0, "height": 400.0},
                "z_index": 1, "status": "running", "agent_id": "claude", "session_id": source.id,
            }))
            .unwrap();
            let mut config = gwt_agent::AgentLaunchBuilder::new(source.agent_id.clone())
                .linked_issue_number(ISSUE)
                .session_mode(SessionMode::Resume)
                .resume_session_id("conversation".to_string())
                .build();
            config.automatic_restore = true;
            Self {
                restore: OwnerSavedSessionRestore {
                    request: serde_json::Value::Null,
                    source,
                    origin: SessionLaunchOrigin::AutomaticRestore,
                    account_switch: None,
                    registry: std::sync::Arc::new(std::sync::Mutex::new(
                        crate::WindowRegistry::from_persisted(crate::empty_workspace_state()),
                    )),
                    placeholders: vec![row],
                    worktree_reserved: false,
                    registry_after: None,
                    launch_started: false,
                    member_reservation: None,
                    pm_prior_assignment: None,
                    refusal: None,
                },
                config,
                prefs: crate::SchedulerPrefs {
                    enabled: true,
                    autonomous_mode: true,
                    ..Default::default()
                },
                root,
            }
        }

        fn words(&self) -> Option<String> {
            let path = crate::scheduler_prefs_path_for_repo_path(self.root.path());
            crate::save_scheduler_prefs(&path, &self.prefs).unwrap();
            words_after_the_end_of_gwt(self.root.path(), &self.restore, &self.config)
        }
    }

    fn silent(what: &str, change: impl FnOnce(&mut Seat)) {
        let mut seat = Seat::cut_off();
        assert!(seat.words().is_some());
        change(&mut seat);
        assert_eq!(seat.words(), None, "{what}");
    }

    #[test]
    fn an_agent_cut_off_at_its_task_is_told_once_to_go_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut seat = Seat::cut_off();
        let words = seat.words().unwrap();
        assert!(
            crate::cli::action_obligation::user_directive::user_directive(&words).is_none(),
            "the words of gwt are no request of the person"
        );
        crate::project_runtime::launch::append_first_message(&mut seat.config, words, false);
        assert_eq!(
            seat.config.args.iter().filter(|arg| *arg == GO_ON).count(),
            1
        );

        // The opened conversation has not worked yet when gwt ends again.
        seat.restore.source.record_hook_event("SessionStart");
        assert_eq!(seat.words(), None);
    }

    #[test]
    fn an_agent_that_waited_or_was_stopped_is_told_nothing() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        silent(
            "it had finished its turn, also to wait for an answer",
            |seat| {
                seat.restore.source.record_completed_stop();
            },
        );
        for status in [
            WindowProcessStatus::Waiting,
            WindowProcessStatus::Idle,
            WindowProcessStatus::Stopped,
            WindowProcessStatus::Interrupted,
            WindowProcessStatus::Error,
        ] {
            silent("its window says that it did not work", |seat| {
                seat.restore.placeholders[0].status = status;
            });
        }
        silent("it ended by itself", |seat| {
            seat.restore.source.update_status(AgentStatus::Interrupted);
        });
        silent("the person closed it", |seat| {
            seat.restore.source.restore_window_on_startup = false;
        });
        silent("the person stopped the task", |seat| {
            let stop = serde_json::json!({"by": "person", "at": "2026-12-27T00:00:00Z"});
            let stop = serde_json::from_value(stop).unwrap();
            seat.prefs.task_stops.insert(ISSUE, stop);
        });
        silent("Run automatically is off", |seat| {
            seat.prefs.enabled = false
        });
        silent("it may not work without asking", |seat| {
            seat.prefs.autonomous_mode = false;
        });
        for until in ["9999-12-31T23:59:59Z", "unreadable"] {
            silent("its tool is at its limit", |seat| {
                let holds = &mut seat.prefs.provider_quota_holds;
                holds.insert("claude".into(), until.into());
            });
        }
        silent("no task holds it any more", |seat| {
            seat.config.linked_issue_number = None;
        });
        silent("a person started it by hand", |seat| {
            seat.restore.source.launch_route = LaunchRoute::Manual;
        });
        silent("a person opened it again", |seat| {
            seat.restore.origin = SessionLaunchOrigin::UserRestart;
        });
        silent("a review starts from its own words", |seat| {
            seat.restore.source.review_dispatch = true;
        });
        silent("a new conversation has a handoff", |seat| {
            seat.config.session_mode = SessionMode::Normal;
        });
    }
}
