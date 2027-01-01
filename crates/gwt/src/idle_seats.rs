//! Seats without work give back what they hold on this machine
//! (agent-seat-and-conversation FR-024 and FR-026).
//!
//! A seat is released by ending its agent's process. Its window, conversation
//! and worktree stay, and Restart continues the conversation in the same
//! window. Everything here is an exclusion: a seat keeps its process whenever
//! something says it may still be needed, and whenever a fact can't be read.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use gwt_agent::{AgentStatus, LaunchRuntimeTarget, Session, SessionRuntimeState};
use gwt_core::timestamp::UtcTimestamp;

use crate::{
    cli::execution_state::{ExecutionBindingState, ExecutionDiagnosisState},
    pm_conversation::{PmConversationAvailability, PmConversationRole, PmConversationSnapshot},
    project_runtime::installation::{
        classify_terminal_window, TerminalCloseEligibility, TerminalWindowFacts,
    },
    scheduler::MonitorInboxState,
    SchedulerState, WindowProcessStatus,
};

/// How long a seat must have been without work. A first value, to be replaced
/// by a measured one.
pub const RELEASE_AFTER: Duration = Duration::from_secs(30 * 60);

/// How often the seats are looked at. Finding one 5 minutes late costs less
/// than reading every idle seat on each convergence tick.
pub const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// What an agent's CLI starts within this time belongs to the CLI, such as its
/// MCP servers. A later process is work the agent left running.
const CLI_START: Duration = Duration::from_secs(120);

/// What the window of a released seat says.
pub const RELEASED_DETAIL: &str = "Paused after 30 minutes without work, to free this computer. \
     Restart continues the same conversation.";

/// A released seat needs nobody. It counts as the idle one it was.
pub fn status_for_attention(status: WindowProcessStatus, released: bool) -> WindowProcessStatus {
    if released && status == WindowProcessStatus::Stopped {
        WindowProcessStatus::Idle
    } else {
        status
    }
}

/// Why this seat still has work, from what gwt recorded about it.
pub fn work_of_seat(
    session: &Session,
    facts: &TerminalWindowFacts,
    issue_state: Option<MonitorInboxState>,
    now: UtcTimestamp,
) -> Option<&'static str> {
    if session.review_dispatch {
        return Some("review");
    }
    if crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path) {
        return Some("pm");
    }
    // gwt removes it when its agent ends, and the conversation needs it.
    if crate::worktree_form::is_ephemeral_worktree_path(&session.worktree_path) {
        return Some("temporary_worktree");
    }
    // What runs in a container can't be seen from here.
    if session.runtime_target != LaunchRuntimeTarget::Host {
        return Some("container");
    }
    // Only Idle says that the turn ended. Waiting is a question to the person,
    // and silence alone says nothing.
    if facts.window_status != WindowProcessStatus::Idle || session.status != AgentStatus::Idle {
        return Some("not_idle");
    }
    if now.whole_seconds_since(last_work(session)) < RELEASE_AFTER.as_secs() as i64 {
        return Some("recent");
    }
    if session.exact_resume_session_id().is_none() {
        return Some("no_conversation_to_continue");
    }
    facts.linked_issue?;
    let (Some(monitor), Some(execution)) = (facts.monitor.as_ref(), facts.execution.as_ref())
    else {
        return Some("unreadable");
    };
    // The terminal convergence closes these, conversation included in history.
    if matches!(
        classify_terminal_window(facts),
        TerminalCloseEligibility::Eligible(_)
    ) {
        return Some("closing");
    }
    if monitor.binds_this_window {
        return Some("assigned");
    }
    if monitor.needs_human {
        return Some("needs_human");
    }
    if execution.settlement_obligation_open || execution.open_obligations > 0 {
        return Some("obligation_open");
    }
    if !matches!(
        execution.status,
        ExecutionDiagnosisState::Completed | ExecutionDiagnosisState::Missing
    ) || !matches!(
        execution.binding,
        ExecutionBindingState::Missing
            | ExecutionBindingState::Stale
            | ExecutionBindingState::Terminal
    ) {
        return Some("execution_open");
    }
    // Queued, launching, and every kind of waiting keep the seat.
    match issue_state {
        None
        | Some(
            MonitorInboxState::Merged
            | MonitorInboxState::Released
            | MonitorInboxState::LaunchFailed
            | MonitorInboxState::AgentFailed,
        ) => None,
        Some(_) => Some("issue_waits"),
    }
}

/// Why this seat is still in use, from what its process and conversation show.
fn use_of_seat(
    runtime: &SessionRuntimeState,
    left_running: Option<bool>,
    asks_the_person: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if runtime.pending_discussion.is_some() {
        return Some("discussion");
    }
    if !runtime
        .active_tool_calls
        .as_ref()
        .is_some_and(std::collections::BTreeSet::is_empty)
    {
        return Some("tool_running");
    }
    if runtime.left_work_going == Some(true) || left_running != Some(false) {
        return Some("process_running");
    }
    asks_the_person().then_some("asks_the_person")
}

/// Whether the seat may be released now. `Err` names what keeps it.
pub fn may_release(
    session: &Session,
    facts: &TerminalWindowFacts,
    monitor: Option<&SchedulerState>,
    sessions_dir: &Path,
    now: UtcTimestamp,
) -> Result<(), &'static str> {
    let issue_state = session
        .linked_issue_number
        .and_then(|issue| monitor?.inbox_item(issue))
        .map(|item| item.state);
    if let Some(work) = work_of_seat(session, facts, issue_state, now) {
        return Err(work);
    }
    let observed = crate::session_inventory::observe_session(session, sessions_dir);
    let ([process], []) = (
        observed.sessions.as_slice(),
        observed.uncertainties.as_slice(),
    ) else {
        return Err("process_unknown");
    };
    let runtime = SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(
        sessions_dir,
        process.host_pid,
        &session.id,
    ))
    .map_err(|_| "unreadable")?;
    let left_running = started_work_below(process.child_pid);
    match use_of_seat(&runtime, left_running, || asks_the_person(session)) {
        Some(in_use) => Err(in_use),
        None => Ok(()),
    }
}

/// When the agent last did something.
fn last_work(session: &Session) -> UtcTimestamp {
    [session.last_hook_event_at, session.last_completed_stop_at]
        .into_iter()
        .flatten()
        .fold(session.last_activity_at, UtcTimestamp::max)
}

/// For how long the agent of this Session has done nothing, where its record
/// can be read.
pub fn secs_since_work(session_id: &str, sessions_dir: &Path, now: UtcTimestamp) -> Option<u64> {
    let session = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).ok()?;
    u64::try_from(now.whole_seconds_since(last_work(&session)).max(0)).ok()
}

/// Whether an agent that ended its turn left work going that ends with its
/// process `cli`. What can't be read counts as work. An answer holds for
/// [`CHECK_EVERY`], since each one reads every process of the computer.
pub fn left_work_going(session_id: &str, cli: u32, sessions_dir: &Path) -> bool {
    type Answers = HashMap<(String, u32), (Instant, bool)>;
    static ANSWERS: OnceLock<Mutex<Answers>> = OnceLock::new();
    let answers = || {
        ANSWERS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let seat = (session_id.to_string(), cli);
    let known = answers().get(&seat).copied();
    if let Some((_, left)) = known.filter(|(at, _)| at.elapsed() < CHECK_EVERY) {
        return left;
    }
    let left = reads_as_left_work(session_id, cli, sessions_dir);
    let mut answers = answers();
    answers.retain(|_, (at, _)| at.elapsed() < CHECK_EVERY);
    answers.insert(seat, (Instant::now(), left));
    left
}

fn reads_as_left_work(session_id: &str, cli: u32, sessions_dir: &Path) -> bool {
    let Ok(session) = Session::load(&sessions_dir.join(format!("{session_id}.toml"))) else {
        return true;
    };
    if session.runtime_target != LaunchRuntimeTarget::Host {
        return true;
    }
    let observed = crate::session_inventory::observe_session(&session, sessions_dir);
    let ([process], []) = (
        observed.sessions.as_slice(),
        observed.uncertainties.as_slice(),
    ) else {
        return true;
    };
    let path = gwt_agent::runtime_state_path_for_pid(sessions_dir, process.host_pid, session_id);
    SessionRuntimeState::load(&path).map_or(true, |runtime| {
        use_of_seat(&runtime, started_work_below(cli), || false).is_some()
    })
}

/// Whether a process below `cli` is work the agent left in the background, such
/// as a server or a watch: one that started after the CLI itself had come up,
/// or that a shell of the CLI runs. A CLI starts its own helpers directly.
fn started_work_below(cli: u32) -> Option<bool> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let started = system.process(Pid::from_u32(cli))?.start_time();
    let processes = system
        .processes()
        .iter()
        .filter(|(_, process)| process.thread_kind().is_none())
        .map(|(pid, process)| {
            (
                pid.as_u32(),
                process.parent().map(Pid::as_u32),
                process.start_time(),
            )
        })
        .collect::<Vec<_>>();
    let in_a_shell = system.processes().values().any(|process| {
        process.thread_kind().is_none()
            && process.parent() == Some(Pid::from_u32(cli))
            && is_shell(&process.name().to_string_lossy())
    });
    Some(in_a_shell || later_descendant(cli, started, &processes))
}

fn is_shell(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    matches!(
        name,
        "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "pwsh" | "powershell"
    )
}

fn later_descendant(cli: u32, started: u64, processes: &[(u32, Option<u32>, u64)]) -> bool {
    let mut below = vec![cli];
    let mut next = 0;
    while let Some(parent) = below.get(next).copied() {
        next += 1;
        for (pid, _, at) in processes
            .iter()
            .filter(|(pid, of, _)| *of == Some(parent) && *pid != cli)
        {
            if at.saturating_sub(started) > CLI_START.as_secs() {
                return true;
            }
            if !below.contains(pid) {
                below.push(*pid);
            }
        }
    }
    false
}

/// Whether the conversation waits for the person's answer. A question in plain
/// words leaves no other trace, so an unreadable conversation counts as one.
fn asks_the_person(session: &Session) -> bool {
    // A seat kept for its question is asked about again on every check, and the
    // answer can't change while nothing happens in the conversation.
    static ANSWERS: OnceLock<Mutex<HashMap<String, (UtcTimestamp, bool)>>> = OnceLock::new();
    let answers = || {
        ANSWERS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let known = answers().get(&session.id).copied();
    if let Some((_, asks)) = known.filter(|(at, _)| *at == session.last_activity_at) {
        return asks;
    }
    let asks = conversation_asks(&crate::pm_conversation::read_for_session(session));
    answers().insert(session.id.clone(), (session.last_activity_at, asks));
    asks
}

fn conversation_asks(conversation: &PmConversationSnapshot) -> bool {
    if conversation.availability != PmConversationAvailability::Ready {
        return true;
    }
    match conversation.messages.last() {
        Some(last) if last.role == PmConversationRole::Assistant => text_asks(&last.text),
        // The person's last words have no answer yet.
        _ => true,
    }
}

fn text_asks(text: &str) -> bool {
    const REQUESTS: [&str; 9] = [
        "?",
        "？",
        "ますか",
        "ですか",
        "でしょうか",
        "ください",
        "下さい",
        "let me know",
        "please",
    ];
    let text = text.to_lowercase();
    REQUESTS.iter().any(|request| text.contains(request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_runtime::installation::{ExecutionTerminalFacts, MonitorTerminalFacts};

    /// What keeps the seat, and the one change that brings it about.
    type Change<T> = (&'static str, fn(&mut T));

    fn at(seconds: i64) -> UtcTimestamp {
        UtcTimestamp::from_unix_seconds(1_800_000_000 + seconds).unwrap()
    }

    fn idle_session(issue: Option<u64>) -> Session {
        let mut session = Session::new("unused", "work/idle", gwt_agent::AgentId::ClaudeCode);
        session.status = AgentStatus::Idle;
        session.agent_session_id = Some("conversation".into());
        session.linked_issue_number = issue;
        session.last_activity_at = at(0);
        session
    }

    fn facts(issue: Option<u64>) -> TerminalWindowFacts {
        TerminalWindowFacts {
            linked_issue: issue,
            session_status: Some(AgentStatus::Idle),
            window_status: WindowProcessStatus::Idle,
            execution: issue.map(|_| ExecutionTerminalFacts {
                status: ExecutionDiagnosisState::Missing,
                binding: ExecutionBindingState::Missing,
                owner_number: None,
                session_matches_execution: false,
                settlement_clear: false,
                settlement_warning_authorized: false,
                settlement_obligation_open: false,
                open_obligations: 0,
                launch_revoked: false,
            }),
            monitor: issue.map(|_| MonitorTerminalFacts::default()),
        }
    }

    #[test]
    fn a_seat_without_work_is_released_after_thirty_minutes() {
        for issue in [None, Some(42)] {
            let work = |now| work_of_seat(&idle_session(issue), &facts(issue), None, now);
            assert_eq!(work(at(30 * 60 - 1)), Some("recent"));
            assert_eq!(work(at(30 * 60)), None);
        }
        // The hooks may have written a later moment than the activity.
        let mut session = idle_session(None);
        session.last_completed_stop_at = Some(at(60));
        assert_eq!(
            work_of_seat(&session, &facts(None), None, at(30 * 60)),
            Some("recent")
        );
    }

    #[test]
    fn a_seat_that_waits_or_works_is_never_released() {
        let late = at(7 * 24 * 60 * 60);
        for status in [
            WindowProcessStatus::Waiting,
            WindowProcessStatus::Running,
            WindowProcessStatus::Starting,
            WindowProcessStatus::Interrupted,
            WindowProcessStatus::Error,
            WindowProcessStatus::Stopped,
        ] {
            let mut facts = facts(None);
            facts.window_status = status;
            assert_eq!(
                work_of_seat(&idle_session(None), &facts, None, late),
                Some("not_idle"),
                "{status:?}"
            );
        }
        let changed: [Change<Session>; 6] = [
            ("temporary_worktree", |session| {
                session.worktree_path = "/work/gwt/.intake-1".into()
            }),
            ("not_idle", |session| {
                session.status = AgentStatus::WaitingInput
            }),
            ("review", |session| session.review_dispatch = true),
            ("container", |session| {
                session.runtime_target = LaunchRuntimeTarget::Docker
            }),
            ("no_conversation_to_continue", |session| {
                session.agent_session_id = None
            }),
            ("recent", |session| {
                session.last_activity_at = at(8 * 24 * 60 * 60)
            }),
        ];
        for (reason, change) in changed {
            let mut session = idle_session(None);
            change(&mut session);
            assert_eq!(
                work_of_seat(&session, &facts(None), None, late),
                Some(reason)
            );
        }
    }

    #[test]
    fn an_issue_that_still_needs_its_seat_keeps_it() {
        let late = at(7 * 24 * 60 * 60);
        let changed: [Change<TerminalWindowFacts>; 9] = [
            ("unreadable", |facts| facts.monitor = None),
            ("unreadable", |facts| facts.execution = None),
            ("assigned", |facts| {
                facts.monitor.as_mut().unwrap().binds_this_window = true
            }),
            ("needs_human", |facts| {
                facts.monitor.as_mut().unwrap().needs_human = true
            }),
            ("obligation_open", |facts| {
                facts.execution.as_mut().unwrap().open_obligations = 1
            }),
            ("execution_open", |facts| {
                facts.execution.as_mut().unwrap().status = ExecutionDiagnosisState::Active
            }),
            ("execution_open", |facts| {
                facts.execution.as_mut().unwrap().status = ExecutionDiagnosisState::Blocked
            }),
            ("execution_open", |facts| {
                facts.execution.as_mut().unwrap().binding = ExecutionBindingState::Unknown
            }),
            ("closing", |facts| {
                facts.monitor.as_mut().unwrap().issue_closed = true
            }),
        ];
        for (reason, change) in changed {
            let mut facts = facts(Some(42));
            change(&mut facts);
            assert_eq!(
                work_of_seat(&idle_session(Some(42)), &facts, None, late),
                Some(reason)
            );
        }
        for (state, expected) in [
            (MonitorInboxState::Queued, Some("issue_waits")),
            (MonitorInboxState::AwaitingVerification, Some("issue_waits")),
            (MonitorInboxState::AgentFailed, None),
            (MonitorInboxState::Merged, None),
        ] {
            assert_eq!(
                work_of_seat(&idle_session(Some(42)), &facts(Some(42)), Some(state), late),
                expected
            );
        }
    }

    #[test]
    fn work_left_running_and_open_questions_keep_the_seat() {
        let mut runtime = SessionRuntimeState::new(AgentStatus::Idle);
        assert_eq!(
            use_of_seat(&runtime, Some(false), || false),
            Some("tool_running"),
            "an unknown set of tool calls is not an empty one"
        );
        runtime.active_tool_calls = Some(Default::default());
        assert_eq!(use_of_seat(&runtime, Some(false), || false), None);
        for running in [None, Some(true)] {
            assert_eq!(
                use_of_seat(&runtime, running, || false),
                Some("process_running")
            );
        }
        assert_eq!(
            use_of_seat(&runtime, Some(false), || true),
            Some("asks_the_person")
        );
        // The CLI says that a command or a time of its own goes on.
        for (left, expected) in [(Some(false), None), (Some(true), Some("process_running"))] {
            runtime.left_work_going = left;
            assert_eq!(use_of_seat(&runtime, Some(false), || false), expected);
        }
        runtime.left_work_going = None;
        runtime
            .active_tool_calls
            .as_mut()
            .unwrap()
            .insert("call-1".into());
        assert_eq!(
            use_of_seat(&runtime, Some(false), || false),
            Some("tool_running")
        );
    }

    #[test]
    fn only_a_process_started_after_the_cli_came_up_is_left_work() {
        let mcp = (11, Some(10), 1_005);
        let unrelated = (90, Some(1), 9_000);
        assert!(!later_descendant(
            10,
            1_000,
            &[(10, Some(1), 1_000), mcp, unrelated]
        ));
        let server = (13, Some(12), 5_000);
        assert!(later_descendant(
            10,
            1_000,
            &[mcp, (12, Some(11), 1_006), server, unrelated]
        ));
    }

    /// A development server that an agent started right away is as young as the
    /// CLI's own helpers. What tells it apart is the shell it runs in.
    #[cfg(unix)]
    #[test]
    fn a_command_in_a_shell_is_left_work_however_early_it_started() {
        let cli = |command: &str| {
            gwt_core::process::hidden_command("perl")
                .args(["-e", command])
                .stdin(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        for (command, left) in [
            (
                "$p = fork // die; exec 'sleep', '60' if !$p; waitpid $p, 0",
                false,
            ),
            (
                "$p = fork // die; exec 'sh', '-c', 'sleep 60; :' if !$p; waitpid $p, 0",
                true,
            ),
        ] {
            let mut cli = cli(command);
            let pid = cli.id();
            let has_child = || {
                let mut system = sysinfo::System::new().unwrap();
                system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
                let child = system.processes().iter().find_map(|(child, process)| {
                    (process.parent().map(sysinfo::Pid::as_u32) == Some(pid)
                        && process.name() != "perl")
                        .then_some(child.as_u32())
                });
                child
            };
            let child = loop {
                if let Some(child) = has_child() {
                    break child;
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            let found = started_work_below(pid);
            for pid in [child, pid] {
                let _ = gwt_core::process::hidden_command("kill")
                    .arg(pid.to_string())
                    .status();
            }
            let _ = cli.wait();
            assert_eq!(found, Some(left), "{command}");
        }
        assert!(is_shell("PowerShell.exe") && is_shell("zsh") && !is_shell("node"));
    }

    #[test]
    fn a_question_in_plain_words_waits_for_the_person() {
        let mut conversation = PmConversationSnapshot {
            conversation_id: Some("conversation".into()),
            availability: PmConversationAvailability::Ready,
            messages: Vec::new(),
            detail: None,
        };
        let mut says = |role, text: &str| {
            conversation
                .messages
                .push(crate::pm_conversation::PmConversationMessage {
                    id: "m".into(),
                    role,
                    text: text.into(),
                    timestamp: None,
                    source_key: None,
                    author: None,
                });
            conversation_asks(&conversation)
        };
        use PmConversationRole::{Assistant, User};
        assert!(says(User, "Fix the login."));
        assert!(!says(Assistant, "Fixed, and the tests pass."));
        assert!(says(Assistant, "Which one should I use?"));
        assert!(!says(Assistant, "直しました。試験も通りました。"));
        assert!(says(Assistant, "どちらにしますか。"));
        assert!(says(Assistant, "番号を教えてください。"));
        conversation.messages.clear();
        assert!(conversation_asks(&conversation));
        conversation.availability = PmConversationAvailability::Unavailable;
        assert!(conversation_asks(&conversation));
    }
}
