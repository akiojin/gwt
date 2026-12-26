//! Issue #9172: what a person asked the PM waits for the PM by itself.
//!
//! The prompt hook keeps the original words as an unverified input. Here that
//! input is compared with the conversation the tool itself recorded, and the
//! one turn it matches is captured as pending. An input is removed only after
//! the saved request has been read back, so nothing asked is lost between the
//! two stores.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    time::Duration,
};

use gwt_core::{
    deadline_budget::DeadlineBudget,
    operation_deadline::{now, NamedFileLock, ScopedOperationDeadline},
    pm_request_tasks::{Action, Actor, ActorKind, IntakeSource, Request, Snapshot, TaskStore},
};

use super::{envelope::IntentBoundaryEvent, pm_reporting};
use crate::pm_conversation::{PmConversationAvailability, PmConversationRole};

/// The end of a turn and a PM start wait for the store, a prompt barely does.
pub(super) const INTAKE_BUDGET: DeadlineBudget =
    DeadlineBudget::new("PM_REQUEST_INTAKE", Duration::from_secs(2));
pub(super) const PROMPT_INTAKE_BUDGET: DeadlineBudget =
    DeadlineBudget::new("PM_REQUEST_PROMPT_INTAKE", Duration::from_millis(300));

/// One PM start adds at most this many requests from earlier sessions.
const MAX_CAPTURES: usize = 20;
const OPERATION_PREFIX: &str = "intake:";

struct Conversation {
    provider: String,
    id: String,
    /// Every turn a person wrote: message id, digest and original.
    turns: Vec<(String, String, String)>,
}

/// Capture what this moment can prove. A failure keeps the inputs.
pub(super) fn settle(event: IntentBoundaryEvent, worktree: &Path, session: Option<&str>) {
    let Some(session) = pm_reporting::registered_pm_session(worktree, session) else {
        return;
    };
    if let Err(error) = settle_registered(event, worktree, &session) {
        tracing::warn!(%error, "the PM's unprocessed inputs stay for the next attempt");
    }
}

fn settle_registered(event: IntentBoundaryEvent, worktree: &Path, session: &str) -> io::Result<()> {
    let project = pm_reporting::project_store(worktree);
    let own = format!(
        "{}/",
        crate::pm_registry::pm_delivery_prompt_sha256(session)
    );
    // The tool has not recorded the prompt that is being submitted right now.
    let current = (event == IntentBoundaryEvent::UserPromptSubmit)
        .then(|| pm_reporting::current_candidate_id(worktree, session))
        .flatten();
    let candidates: Vec<_> = pm_reporting::intake_candidates_newest_first(&project)?
        .into_iter()
        // A PM start also finishes what an earlier PM left behind.
        .filter(|id| event == IntentBoundaryEvent::SessionStart || id.starts_with(&own))
        .filter(|id| Some(id) != current.as_ref())
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    let budget = if event == IntentBoundaryEvent::UserPromptSubmit {
        &PROMPT_INTAKE_BUDGET
    } else {
        &INTAKE_BUDGET
    };
    let deadline = now() + budget.resolve();
    let _deadline = ScopedOperationDeadline::enter(deadline);

    // Conversations are read before the registration lock is taken.
    let mut conversations = BTreeMap::new();
    let mut matched = Vec::new();
    for id in candidates {
        if matched.len() >= MAX_CAPTURES || now() >= deadline {
            break;
        }
        let candidate = match pm_reporting::load_intake_candidate(&project, &id) {
            Ok(candidate) => candidate,
            Err(error) => {
                tracing::warn!(%error, "an unprocessed PM input is unreadable and stays");
                continue;
            }
        };
        let conversation = conversations
            .entry(candidate.observation.session_id.clone())
            .or_insert_with(|| conversation(&project, &candidate.observation.session_id));
        let Some(conversation) = conversation else {
            continue;
        };
        let turns: Vec<_> = conversation
            .turns
            .iter()
            .filter(|(_, digest, _)| *digest == candidate.prompt_sha256)
            .filter_map(|(message, digest, original)| {
                source(&project, conversation, message, digest, original)
            })
            .collect();
        if !turns.is_empty() {
            matched.push((id, turns));
        }
    }
    if matched.is_empty() {
        return Ok(());
    }

    let prefs = project.join("project-state/agents.json");
    let _authority = NamedFileLock::acquire(&prefs.with_file_name("pm.lock"), "pm_request_intake")?;
    if !crate::pm_registry::session_is_registered_pm(&prefs, session) {
        return Ok(());
    }
    let store = TaskStore::for_repo(worktree);
    let mut state = store.read().map_err(io::Error::other)?;
    for (id, turns) in matched {
        state = match capture(&store, state, &id, turns) {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(%error, "a PM input could not be saved and stays unprocessed");
                store.read().map_err(io::Error::other)?
            }
        };
        if state.as_ref().is_some_and(|state| is_saved(state, &id)) {
            pm_reporting::remove_intake_candidate(&project, &id)?;
        }
    }
    Ok(())
}

/// The turns a person wrote in the conversation of one PM session of this
/// project, or `None` while the tool's own record cannot be read.
fn conversation(project: &Path, session_id: &str) -> Option<Conversation> {
    gwt_agent::validate_session_id_path_component(session_id).ok()?;
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()?;
    if session.id != session_id
        || !super::is_resident_pm_worktree(&session.worktree_path)
        || pm_reporting::project_store(&session.worktree_path) != project
    {
        return None;
    }
    let native = crate::pm_conversation::read_whole_for_session(&session);
    if native.availability != PmConversationAvailability::Ready {
        return None;
    }
    Some(Conversation {
        provider: session.agent_id.command().to_owned(),
        id: native.conversation_id?,
        turns: native
            .messages
            .into_iter()
            .filter(|message| {
                message.role == PmConversationRole::User
                    && !crate::pm_conversation::internal_prompt(&message.text)
            })
            .map(|message| {
                let digest = gwt_core::pm_authorization::digest(message.text.as_bytes());
                (message.id, digest, message.text)
            })
            .collect(),
    })
}

fn source(
    project: &Path,
    conversation: &Conversation,
    message: &str,
    digest: &str,
    original: &str,
) -> Option<IntakeSource> {
    crate::pm_conversation::native_intake_source(
        project,
        &conversation.provider,
        &conversation.id,
        message,
        digest,
        original,
    )
}

fn is_saved(state: &Snapshot, id: &str) -> bool {
    let operation = format!("{OPERATION_PREFIX}{id}");
    state.receipts.iter().any(|receipt| {
        receipt.operation_id == operation
            && receipt
                .source_id
                .as_ref()
                .is_some_and(|source| state.sources.contains_key(source))
    })
}

/// Save one input as the first matching turn no other input stands for, and
/// return the store as it reads afterwards.
fn capture(
    store: &TaskStore,
    mut state: Option<Snapshot>,
    id: &str,
    turns: Vec<IntakeSource>,
) -> Result<Option<Snapshot>, gwt_core::pm_request_tasks::TaskError> {
    use gwt_core::pm_request_tasks::TaskError;

    // Another writer may move the revision between the read and the write.
    for _ in 0..3 {
        if state.as_ref().is_some_and(|state| is_saved(state, id)) {
            break;
        }
        let taken: BTreeSet<&str> = state
            .iter()
            .flat_map(|state| &state.receipts)
            .filter(|receipt| receipt.operation_id.starts_with(OPERATION_PREFIX))
            .filter_map(|receipt| receipt.source_id.as_deref())
            .collect();
        let Some(source) = turns.iter().find(|turn| !taken.contains(turn.id.as_str())) else {
            break;
        };
        let result = store.apply(
            &Actor {
                kind: ActorKind::Intake,
                id: source.authority.session_id.clone(),
            },
            &Request {
                operation_id: format!("{OPERATION_PREFIX}{id}"),
                expected_revision: state.as_ref().map_or(0, |state| state.revision),
                reason: "A person's turn, matched with the recorded conversation".into(),
                action: Action::Capture {
                    source: source.clone(),
                },
            },
        );
        state = store.read()?;
        match result {
            Ok(_) | Err(TaskError::Conflict { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::hook::{envelope::HookOutput, event_dispatcher::handle_with_input};
    use gwt_core::{
        deadline_budget::ScopedDeadlineBudget,
        test_support::{ScopedEnvOverride, ScopedGwtHome},
    };
    use serde_json::json;
    use std::{fs, path::PathBuf};

    /// One project whose PM can be replaced, with a tool that records turns.
    struct Project {
        home: PathBuf,
        repo: PathBuf,
        pm: PathBuf,
    }

    impl Project {
        fn new(home: &Path, name: &str) -> Self {
            let repo = home.join(name);
            fs::create_dir_all(&repo).unwrap();
            let pm = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
            fs::create_dir_all(&pm).unwrap();
            Self {
                home: home.to_path_buf(),
                repo,
                pm,
            }
        }

        fn register(&self, session_id: &str, agent: gwt_agent::AgentId) {
            crate::pm_registry::save_pm_prefs(
                &crate::pm_registry::pm_prefs_path_for_repo_path(&self.repo),
                &crate::pm_registry::PmPrefs {
                    registration: Some(crate::pm_registry::PmRegistration {
                        session_id: session_id.into(),
                        agent_id: agent.command().into(),
                        worktree_path: self.pm.display().to_string(),
                        created_at: None,
                        consecutive_crashes: 0,
                        next_not_before: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
            self.session(session_id, agent);
        }

        fn session(&self, session_id: &str, agent: gwt_agent::AgentId) {
            let mut session = gwt_agent::Session::new(&self.pm, "pm", agent);
            session.id = session_id.into();
            session.agent_session_id = Some(format!("talk-{session_id}"));
            fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
            session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        }

        /// The tool writes the whole conversation of one session.
        fn recorded(&self, session_id: &str, turns: &[(&str, &str)]) {
            let directory = self.home.join("claude/projects/project");
            fs::create_dir_all(&directory).unwrap();
            let talk = format!("talk-{session_id}");
            let rows: String = turns
                .iter()
                .map(|(id, text)| {
                    let row = json!({"type":"user","uuid":id,"sessionId":talk,"cwd":self.pm,
                        "message":{"role":"user","content":text}});
                    format!("{row}\n")
                })
                .collect();
            fs::write(directory.join(format!("{talk}.jsonl")), rows).unwrap();
        }

        fn hook(&self, session_id: &str, event: &str, prompt: &str) -> String {
            let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
            let input = json!({"prompt":prompt}).to_string();
            let output: HookOutput =
                handle_with_input(event, &input, &self.pm, Some(session_id)).unwrap();
            let mut bytes = Vec::new();
            output.serialize_to(&mut bytes).unwrap();
            String::from_utf8(bytes).unwrap()
        }

        fn state(&self) -> Option<Snapshot> {
            TaskStore::for_repo(&self.repo).read().unwrap()
        }

        fn pending(&self) -> Vec<String> {
            self.state().map_or_else(Vec::new, |state| {
                state
                    .pending
                    .iter()
                    .map(|id| state.sources[id].original.clone())
                    .collect()
            })
        }

        fn unprocessed(&self) -> usize {
            pm_reporting::intake_candidates_newest_first(&pm_reporting::project_store(&self.pm))
                .unwrap()
                .len()
        }
    }

    fn with_home(run: impl FnOnce(&Path)) {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _budgets = [
            &INTAKE_BUDGET,
            &PROMPT_INTAKE_BUDGET,
            &pm_reporting::REQUEST_TASK_READ_BUDGET,
        ]
        .map(ScopedDeadlineBudget::hang_guard);
        // The prompt event caps every wait, so keep that cap ahead of the test.
        let _clock =
            gwt_core::operation_deadline::ScopedOperationClock::set(std::time::Instant::now());
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _claude = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path().join("claude"));
        let _codex = ScopedEnvOverride::set("CODEX_HOME", home.path().join("codex"));
        let _thread = ScopedEnvOverride::unset("CODEX_THREAD_ID");
        let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let _forward = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        run(home.path());
    }

    /// AC-1, AC-5: a turn waits once without any PM operation, however often
    /// the same moment comes back, and equal words asked twice are two turns.
    #[test]
    fn every_human_turn_waits_exactly_once_without_a_pm_operation() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            project.hook("pm-a", "UserPromptSubmit", "ログに検索を付けて");
            assert_eq!(project.pending(), Vec::<String>::new());
            project.recorded("pm-a", &[("m1", "ログに検索を付けて")]);
            for _ in 0..2 {
                project.hook("pm-a", "Stop", "");
                assert_eq!(project.pending(), ["ログに検索を付けて"]);
                assert_eq!(project.unprocessed(), 0);
            }

            let turns = [
                ("m1", "ログに検索を付けて"),
                ("m2", "続けて"),
                ("m3", "続けて"),
            ];
            for count in 2..=3 {
                project.hook("pm-a", "UserPromptSubmit", "続けて");
                project.recorded("pm-a", &turns[..count]);
                project.hook("pm-a", "Stop", "");
                assert_eq!(project.pending().len(), count);
            }
            assert_eq!(project.unprocessed(), 0);
        });
    }

    /// AC-1: a turn that was interrupted waits once the next one begins, and
    /// the prompt being submitted is never counted as left behind.
    #[test]
    fn an_interrupted_turn_waits_when_the_next_prompt_arrives() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            let first = project.hook("pm-a", "UserPromptSubmit", "一つ目");
            assert!(!first.contains("Unprocessed inputs"), "{first}");
            project.recorded("pm-a", &[("m1", "一つ目")]);
            let next = project.hook("pm-a", "UserPromptSubmit", "二つ目");
            assert_eq!(project.pending(), ["一つ目"]);
            assert!(next.contains("pending intake 1"), "{next}");
            assert!(!next.contains("Unprocessed inputs"), "{next}");
        });
    }

    /// AC-2: another PM on another tool finds the unanswered turn once.
    #[test]
    fn a_replacement_pm_finds_the_unanswered_turn_once() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            project.hook("pm-a", "UserPromptSubmit", "返事の前に止まる依頼");
            project.recorded("pm-a", &[("m1", "返事の前に止まる依頼")]);
            project.register("pm-b", gwt_agent::AgentId::Codex);
            for session in ["pm-b", "pm-b"] {
                let context = project.hook(session, "SessionStart", "");
                assert!(context.contains("pending intake 1"), "{context}");
            }
            project.register("pm-c", gwt_agent::AgentId::ClaudeCode);
            project.hook("pm-c", "SessionStart", "");
            assert_eq!(project.pending(), ["返事の前に止まる依頼"]);
            assert_eq!(project.unprocessed(), 0);
        });
    }

    /// AC-3: notices, other projects and unregistered sessions add nothing.
    #[test]
    fn notices_and_foreign_sessions_add_nothing() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            let notice = "<task-notification><task-id>1</task-id><status>completed</status><summary>done</summary></task-notification>";
            project.hook("pm-a", "UserPromptSubmit", notice);
            project.recorded("pm-a", &[("m1", notice)]);
            project.hook("pm-a", "Stop", "");

            project.session("worker", gwt_agent::AgentId::ClaudeCode);
            project.hook("worker", "UserPromptSubmit", "PMではない席への発言");
            project.recorded("worker", &[("w1", "PMではない席への発言")]);
            project.hook("worker", "Stop", "");

            let other = Project::new(home, "other");
            other.register("pm-other", gwt_agent::AgentId::ClaudeCode);
            other.hook("pm-other", "UserPromptSubmit", "別のプロジェクトへの発言");
            other.recorded("pm-other", &[("o1", "別のプロジェクトへの発言")]);
            other.hook("pm-other", "Stop", "");
            project.hook("pm-a", "SessionStart", "");

            assert!(project.state().is_none());
            assert_eq!(project.unprocessed(), 0);
            assert_eq!(other.pending(), ["別のプロジェクトへの発言"]);

            // Equal words in another project's conversation prove nothing.
            project.hook("pm-a", "UserPromptSubmit", "照らせない発言");
            other.recorded("pm-other", &[("o2", "照らせない発言")]);
            project.hook("pm-a", "Stop", "");
            assert!(project.state().is_none());
            assert_eq!(project.unprocessed(), 1);
        });
    }

    /// AC-3: what the decision queue sends to the PM's window is no request of
    /// a person, and an answer it already keeps is no second one.
    #[test]
    fn messages_of_the_decision_queue_add_nothing() {
        use gwt_core::decision_queue::{self as queue, AnsweredBy, GonePremise, Waiter};
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            let asked = |target: &str| {
                let registration = queue::Registration {
                    kind: Some("product".into()),
                    target: Some(target.into()),
                    question: Some(format!("{target}を残しますか?\n今は使われていません。")),
                    materials: Some("記録".into()),
                    options: vec!["残す".into(), "外す".into()],
                    option_effects: vec!["今のまま".into(), "無くなる".into()],
                    recommendation: Some("外す".into()),
                    reason: Some("使われていない".into()),
                    against: Some("無し。使う所を探した".into()),
                    unknowns: Some("無し".into()),
                    session_id: Some("pm-a".into()),
                    from_pm: true,
                    ..Default::default()
                };
                queue::register(&project.repo, &registration)
                    .unwrap()
                    .item
                    .id
            };
            let told = |id: &str| {
                queue::pending_deliveries(&project.repo)
                    .unwrap()
                    .into_iter()
                    .find(|told| told.decision_id == id && told.waiter == Waiter::Pm)
                    .unwrap()
                    .message
            };
            let gone = asked("古い表");
            let why = ("12月24日", "時期が過ぎた");
            queue::withdraw(
                &project.repo,
                &gone,
                GonePremise::Expired,
                why.0,
                why.1,
                AnsweredBy::Cli,
            )
            .unwrap();
            let kept = asked("新しい表");
            queue::answer(&project.repo, &kept, "1. 残す", AnsweredBy::User).unwrap();
            let answered = told(&kept);
            let mut turns = Vec::new();
            for text in [told(&gone), answered] {
                let output = project.hook("pm-a", "UserPromptSubmit", &text);
                assert!(!output.contains("Unprocessed inputs"), "{output}");
                turns.push((format!("m{}", turns.len()), text));
                let recorded: Vec<_> = turns
                    .iter()
                    .map(|(id, text)| (id.as_str(), text.as_str()))
                    .collect();
                project.recorded("pm-a", &recorded);
                let output = project.hook("pm-a", "Stop", "");
                assert!(!output.contains("Q&A report"), "{output}");
                assert!(!output.contains("theme decision"), "{output}");
                assert_eq!(project.unprocessed(), 0);
                assert!(project.state().is_none());
            }

            // A person who adds words to a notice is still heard.
            let more = format!("{}\nこの表はやはり残して", turns[0].1);
            project.hook("pm-a", "UserPromptSubmit", &more);
            project.recorded("pm-a", &[("m9", &more)]);
            project.hook("pm-a", "Stop", "");
            assert_eq!(project.pending(), [more]);
        });
    }

    /// AC-4, AC-5: a failed save keeps the input, says how many wait and is
    /// repaired by the next attempt without a second request.
    #[test]
    fn a_failed_save_keeps_the_input_and_says_how_many_wait() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            project.hook("pm-a", "UserPromptSubmit", "一つ目");
            project.recorded("pm-a", &[("m1", "一つ目")]);
            project.hook("pm-a", "Stop", "");
            let state = pm_reporting::project_store(&project.pm)
                .join("project-state/request-tasks/state.json");
            let saved = fs::read(&state).unwrap();

            fs::write(&state, "broken task store").unwrap();
            project.hook("pm-a", "UserPromptSubmit", "二つ目");
            project.recorded("pm-a", &[("m1", "一つ目"), ("m2", "二つ目")]);
            project.hook("pm-a", "Stop", "");
            assert_eq!(project.unprocessed(), 1);
            let context = project.hook("pm-a", "SessionStart", "");
            assert!(context.contains("Unprocessed inputs: 1"), "{context}");
            assert!(context.contains("unreadable"), "{context}");
            assert!(!context.contains("pending intake 0"), "{context}");

            fs::write(&state, saved).unwrap();
            for _ in 0..2 {
                let context = project.hook("pm-a", "SessionStart", "");
                assert!(context.contains("pending intake 2"), "{context}");
                assert!(!context.contains("Unprocessed inputs"), "{context}");
            }
            assert_eq!(project.unprocessed(), 0);
        });
    }

    /// AC-5: the save succeeded but the input outlived it, as after a crash
    /// between the two; and a turn the PM captured by hand stays one turn.
    #[test]
    fn an_input_that_was_already_saved_is_only_cleared() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            project.hook("pm-a", "UserPromptSubmit", "一度だけ");
            let store = pm_reporting::project_store(&project.pm);
            let [id] = pm_reporting::intake_candidates_newest_first(&store)
                .unwrap()
                .try_into()
                .unwrap();
            let file = store
                .join("project-state/pm-reporting/intake-candidates")
                .join(format!("{id}.json"));
            let original = fs::read(&file).unwrap();
            project.recorded("pm-a", &[("m1", "一度だけ")]);
            project.hook("pm-a", "Stop", "");
            let revision = project.state().unwrap().revision;
            fs::write(&file, original).unwrap();
            project.hook("pm-a", "SessionStart", "");
            assert_eq!(project.unprocessed(), 0);
            assert_eq!(project.state().unwrap().revision, revision);
            assert_eq!(project.pending(), ["一度だけ"]);
        });
    }

    /// AC-6: the overall PM types the owner's words into the project's PM as
    /// they were written, and they wait there like any other turn.
    #[test]
    fn words_passed_on_by_the_overall_pm_wait_in_their_project() {
        with_home(|home| {
            let project = Project::new(home, "repo");
            project.register("pm-a", gwt_agent::AgentId::ClaudeCode);
            let delivery: crate::overall_pm::delivery::Delivery = serde_json::from_value(json!({
                "id":"d1","to":"project","at":"2026-12-25T00:00:00Z",
                "kind":"owner","message_id":"o1","text":"まとめ役に話した依頼"
            }))
            .unwrap();
            let typed = delivery.prompt().unwrap();
            let typed = typed.trim_end_matches('\r');
            project.hook("pm-a", "UserPromptSubmit", typed);
            project.recorded("pm-a", &[("m1", typed)]);
            project.hook("pm-a", "Stop", "");
            project.hook("pm-a", "SessionStart", "");
            assert_eq!(project.pending(), ["まとめ役に話した依頼"]);
        });
    }
}
