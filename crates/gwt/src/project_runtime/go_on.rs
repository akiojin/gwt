//! An agent that the end of gwt cut off at its work is told to go on when its
//! conversation is opened again (agent-interruption-lifecycle FR-076). Without
//! it the agent waits at its prompt until the Project Manager looks around,
//! and for good when the Project Manager cannot.
use std::path::Path;

use gwt_agent::{LaunchConfig, LaunchRoute, SessionLaunchOrigin, SessionMode};
use gwt_core::timestamp::UtcTimestamp;

use super::agent_dispatch::OwnerWindowRegistry;
use super::installation::OwnerSavedSessionRestore;
use crate::{
    cli::action_obligation, pm_conversation::broken_off::last_turn_was_broken_off,
    window_registry::WorkedAtEnd,
};

const GO_ON: &str = "[gwt] gwt ended while you worked, and has opened this conversation again. Go on where it stopped, and do not repeat what is done.";

/// Reads who worked when gwt ended, before the first change of a window writes
/// the rows of this start over it. Who stopped with the project says so there.
pub(super) fn remember_who_worked(root: &Path, registry: &OwnerWindowRegistry) {
    let path = crate::persistence::workspace_state_path(root);
    let (Ok(saved), Ok(mut registry)) = (crate::load_workspace_state(&path), registry.lock())
    else {
        return;
    };
    let worked = saved.windows.into_iter().filter_map(|row| {
        let how = match row.status {
            _ if !row.preset.is_agent_terminal() => return None,
            _ if row.at_limit => WorkedAtEnd::AtALimit,
            crate::WindowProcessStatus::Running => WorkedAtEnd::InATurn,
            _ => return None,
        };
        Some((row.session_id?, how))
    });
    registry.set_worked_at_end(worked.collect());
}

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
    // A window that waited for an answer or for a sign-in says so, also when
    // the last hook was from inside a turn. One that waited for a limit goes on
    // like any other: refused once more, it waits as it did before.
    let worked = (restore.registry.lock().ok())
        .and_then(|mut registry| registry.take_worked_at_end(&source.id));
    let waited_for_a_limit = worked == Some(WorkedAtEnd::AtALimit);
    let at_work = worked.is_some()
        && (waited_for_a_limit || source.cut_off_at_work())
        && source.restore_window_on_startup
        && action_obligation::paused_since(&source.worktree_path, &source.id).is_none()
        && !last_turn_was_broken_off(source);
    if !task_opened_again || !at_work {
        return None;
    }
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root)).ok()?;
    let now = UtcTimestamp::now();
    let at_limit = !waited_for_a_limit
        && (crate::conversation_move::is_at_limit(&source.id, now)
            || prefs
                .provider_quota_holds
                .get(source.agent_id.command())
                .is_some_and(|until| {
                    UtcTimestamp::parse_rfc3339(until).is_none_or(|until| until > now)
                }));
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
    use crate::{
        project_runtime::agent_dispatch::{load_owner_registry, publish_owned_process_window},
        WindowProcessStatus,
    };
    use gwt_agent::AgentStatus;

    const ISSUE: u64 = 7;

    struct Seat {
        root: tempfile::TempDir,
        window: WindowProcessStatus,
        at_limit: bool,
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
                    registry: load_owner_registry(root.path()).unwrap(),
                    placeholders: Vec::new(),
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
                window: WindowProcessStatus::Running,
                at_limit: false,
                root,
            }
        }

        /// Starts gwt again on what it left on disk.
        fn starts(&mut self) {
            let root = self.root.path();
            let saved: crate::PersistedWindowRegistry = serde_json::from_value(serde_json::json!({
                "windows": [{
                    "id": "agent-1", "title": "Claude Code", "preset": "agent",
                    "geometry": {"x": 0.0, "y": 0.0, "width": 600.0, "height": 400.0},
                    "z_index": 1, "status": self.window, "agent_id": "claude",
                    "session_id": self.restore.source.id, "at_limit": self.at_limit,
                }],
                "next_z_index": 2,
            }))
            .unwrap();
            let path = crate::persistence::workspace_state_path(root);
            crate::persistence::save_workspace_state(&path, &saved).unwrap();
            let registry = load_owner_registry(root).unwrap();
            remember_who_worked(root, &registry);
            // The Project Manager always opens first.
            let mut manager = saved.windows[0].clone();
            manager.id = "agent-2".into();
            manager.session_id = Some("manager".into());
            let project = gwt_core::paths::resolve_project_scope(root).hash;
            let id = format!("{}::agent-2", project.as_str());
            let open = std::sync::atomic::AtomicBool::new(true);
            assert!(
                publish_owned_process_window(&registry, root, &id, None, manager, &open).is_ok()
            );
            self.restore.registry = registry;
        }

        /// What the agent hears when the start opens its conversation.
        fn words(&mut self) -> Option<String> {
            self.starts();
            self.opens()
        }

        fn opens(&self) -> Option<String> {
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
            action_obligation::user_directive::user_directive(&words).is_none(),
            "the words of gwt are no request of the person"
        );
        crate::project_runtime::launch::append_first_message(&mut seat.config, words, false);
        assert_eq!(
            seat.config.args.iter().filter(|arg| *arg == GO_ON).count(),
            1
        );

        assert_eq!(seat.opens(), None, "one start says it once");
        // A crash leaves the mark that startup puts on an unfinished turn.
        seat.restore.source.record_interruption();
        assert!(seat.words().is_some());

        // The opened conversation has not worked yet when gwt ends again.
        seat.restore.source.record_hook_event("SessionStart");
        assert_eq!(seat.words(), None);
    }

    /// Nobody else wakes it once the limit has ended.
    #[test]
    fn an_agent_that_waited_for_a_limit_is_told_to_go_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut seat = Seat::cut_off();
        (seat.window, seat.at_limit) = (WindowProcessStatus::Waiting, true);
        // The account that took it over had not heard of the work yet.
        seat.restore.source.record_hook_event("SessionStart");
        let holds = &mut seat.prefs.provider_quota_holds;
        holds.insert("claude".into(), "9999-12-31T23:59:59Z".into());
        assert_eq!(seat.words().as_deref(), Some(GO_ON));
        seat.prefs.enabled = false;
        assert_eq!(seat.words(), None, "Run automatically is off");
    }

    #[test]
    fn an_agent_that_waited_or_was_stopped_is_told_nothing() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let claude = home.path().join(".claude");
        let _claude = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude);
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
                seat.window = status;
            });
        }
        silent("the person paused it", |seat| {
            let source = &seat.restore.source;
            action_obligation::pause(&source.worktree_path, &source.id).unwrap();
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
        // Its record stays, so this one comes last.
        silent("the person broke its turn off", |_| {
            let folder = claude.join("projects/task");
            std::fs::create_dir_all(&folder).unwrap();
            let mark = serde_json::json!({
                "type": "user", "timestamp": "2026-12-27T05:00:00Z",
                "message": {"content": "[Request interrupted by user]"},
            });
            std::fs::write(folder.join("conversation.jsonl"), mark.to_string()).unwrap();
        });
    }
}
