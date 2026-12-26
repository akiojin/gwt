//! What one task has used in tokens, over every agent, reviewer and
//! conversation that worked on it (agent-seat-and-conversation FR-021 to
//! FR-023). The conversations are read only when somebody asks.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use gwt_agent::Session;
use gwt_core::{
    timestamp::UtcTimestamp,
    usage::{
        cache::{ConversationUsage, UsageCache},
        ConsumptionBreakdown, UsageProvider,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

impl Tokens {
    fn add(&mut self, used: &ConsumptionBreakdown) {
        self.input += used.input;
        self.cached += used.cached;
        self.output += used.output;
    }
}

/// What one agent used on the task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTokens {
    #[serde(flatten)]
    pub tokens: Tokens,
    /// Something it used could not be measured, so it used more than this.
    pub unknown: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTokens {
    #[serde(flatten)]
    pub tokens: Tokens,
    pub conversations: u32,
    /// Those of `conversations` that used more than the sums hold: their use, or
    /// a part of it, is nowhere to be read.
    pub unknown: u32,
    /// How often a later conversation began anew, and what its first answer had
    /// to read before it could go on.
    pub restarts: u32,
    pub read_again: u64,
    /// By gwt Session.
    pub agents: BTreeMap<String, AgentTokens>,
}

fn provider_of(session: &Session) -> Option<UsageProvider> {
    match session.agent_id {
        gwt_agent::AgentId::Codex => Some(UsageProvider::Codex),
        gwt_agent::AgentId::ClaudeCode => Some(UsageProvider::ClaudeCode),
        gwt_agent::AgentId::GrokBuild => Some(UsageProvider::GrokBuild),
        _ => None,
    }
}

fn conversations_of(session: &Session) -> impl Iterator<Item = &str> {
    let earlier = session.session_history.iter();
    earlier
        .map(|entry| entry.agent_session_id.as_str())
        .chain(session.agent_session_id.as_deref())
        .filter(|id| !id.trim().is_empty())
}

/// Read what the agents of `issue_number` used from their own transcripts.
pub fn read(project_root: &Path, issue_number: u64) -> std::io::Result<TaskTokens> {
    let sessions =
        match gwt_agent::session_ledger::load_sessions_shared(&gwt_core::paths::gwt_sessions_dir())
        {
            // Nobody has started an agent on this computer yet.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            sessions => sessions?,
        };
    let root = dunce::canonicalize(project_root)?;
    let on_task = |session: &Session| {
        session.linked_issue_number == Some(issue_number)
            && dunce::canonicalize(
                session
                    .project_state_root
                    .as_deref()
                    .unwrap_or(&session.worktree_path),
            )
            .is_ok_and(|project| project == root)
    };
    let mut cache = UsageCache::default();
    Ok(add_up(&sessions, on_task, |session, provider, id| {
        let home = match provider {
            UsageProvider::Codex => session
                .codex_auth_root
                .as_ref()
                .map(|root| root.path.clone())
                .or_else(gwt_core::usage::codex::codex_home),
            UsageProvider::GrokBuild => session
                .execution_account
                .as_ref()
                .and_then(|account| account.credential_home.as_ref().map(Into::into))
                .or_else(gwt_core::usage::grok::grok_home),
            _ => crate::account_homes::claude_session_home(session),
        }?;
        cache.conversation_answers(&home, provider, id)
    }))
}

fn add_up(
    sessions: &[Arc<Session>],
    on_task: impl Fn(&Session) -> bool,
    mut answers_of: impl FnMut(&Session, UsageProvider, &str) -> Option<ConversationUsage>,
) -> TaskTokens {
    let mut total = TaskTokens::default();
    let mut wanted = HashSet::new();
    for session in sessions.iter().filter(|session| on_task(session)) {
        let agent = total.agents.entry(session.id.clone()).or_default();
        let provider = provider_of(session);
        let mut any = false;
        for id in conversations_of(session) {
            any = true;
            if let Some(provider) = provider {
                wanted.insert((provider, id));
            }
        }
        // A start that failed used nothing.
        let ran = any
            || session.last_hook_event.is_some()
            || session.last_exit_code.is_some()
            || matches!(
                session.status,
                gwt_agent::AgentStatus::Running
                    | gwt_agent::AgentStatus::Idle
                    | gwt_agent::AgentStatus::WaitingInput
            );
        // Another tool, or one that never said which conversation it had.
        if ran && (provider.is_none() || !any) {
            agent.unknown = true;
            total.conversations += 1;
            total.unknown += 1;
        }
    }
    // Who had each conversation, the first one first. An agent that goes on
    // with its next task may keep it, so an answer belongs to the one who had
    // it at the time.
    let mut holders = HashMap::<_, Vec<&Session>>::new();
    for session in sessions {
        let Some(provider) = provider_of(session) else {
            continue;
        };
        for id in conversations_of(session) {
            if wanted.contains(&(provider, id)) {
                let holders = holders.entry((provider, id)).or_default();
                if !holders.iter().any(|holder| holder.id == session.id) {
                    holders.push(session);
                }
            }
        }
    }
    let mut read = Vec::new();
    for ((provider, id), mut holders) in holders {
        holders.sort_by_key(|session| (session.created_at, session.id.clone()));
        let answers = holders
            .iter()
            .rev()
            .find_map(|session| answers_of(session, provider, id));
        read.push((holders, id, answers));
    }
    // A copied conversation begins with the answers of the one it came from,
    // so the older one counts them.
    let began = |usage: &Option<ConversationUsage>| {
        usage.as_ref().and_then(|usage| {
            usage
                .answers
                .iter()
                .filter(|answer| !answer.subagent)
                .map(|answer| answer.at)
                .min()
        })
    };
    read.sort_by_key(|(holders, id, answers)| (holders[0].created_at, began(answers), *id));
    let mut counted = HashSet::new();
    let mut starts = Vec::<(UtcTimestamp, u64)>::new();
    for (holders, _, usage) in read {
        total.conversations += 1;
        if usage.as_ref().is_none_or(|usage| !usage.complete) {
            total.unknown += 1;
            for session in holders.iter().filter(|session| on_task(session)) {
                total.agents.entry(session.id.clone()).or_default().unknown = true;
            }
        }
        let answers = usage.map_or_else(Vec::new, |usage| usage.answers);
        let holder_at = |at: UtcTimestamp| {
            let later = holders.partition_point(|session| session.created_at <= at);
            holders[later.saturating_sub(1)]
        };
        let mut first: Option<(UtcTimestamp, u64, bool)> = None;
        for answer in answers {
            if answer.answer.is_some_and(|answer| !counted.insert(answer)) {
                continue;
            }
            let session = holder_at(answer.at);
            let mine = on_task(session);
            if !answer.subagent && first.is_none_or(|(at, ..)| answer.at < at) {
                first = Some((answer.at, answer.used.input + answer.used.cached, mine));
            }
            if mine {
                total.tokens.add(&answer.used);
                let agent = total.agents.entry(session.id.clone()).or_default();
                agent.tokens.add(&answer.used);
            }
        }
        if let Some((at, read, true)) = first {
            starts.push((at, read));
        }
    }
    starts.sort_unstable();
    for (_, read) in starts.into_iter().skip(1) {
        total.restarts += 1;
        total.read_again += read;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_agent::{AgentId, AgentSessionHistoryEntry, AgentStatus};
    use gwt_core::{
        test_support::{ScopedEnvOverride, ScopedGwtHome},
        usage::cache::AnswerUsage,
    };

    fn at(minute: i64) -> UtcTimestamp {
        UtcTimestamp::parse_rfc3339("2026-12-26T00:00:00Z").unwrap()
            + time::Duration::minutes(minute)
    }

    fn session(id: &str, issue: u64, start: i64, conversations: &[&str]) -> Arc<Session> {
        let mut session = Session::new("/project", "work/1", AgentId::ClaudeCode);
        session.id = id.into();
        session.linked_issue_number = Some(issue);
        session.created_at = at(start);
        session.status = AgentStatus::Stopped;
        let (last, earlier) = conversations.split_last().unwrap_or((&"", &[]));
        session.agent_session_id = Some((*last).to_owned());
        session.session_history = earlier
            .iter()
            .map(|id| AgentSessionHistoryEntry {
                agent_session_id: (*id).to_owned(),
                started_at: at(start),
            })
            .collect();
        Arc::new(session)
    }

    fn answer(minute: i64, id: u64, input: u64, cached: u64, output: u64) -> AnswerUsage {
        AnswerUsage {
            at: at(minute),
            used: ConsumptionBreakdown {
                input,
                cached,
                output,
                ..Default::default()
            },
            answer: Some(id),
            subagent: false,
        }
    }

    fn tokens(input: u64, cached: u64, output: u64) -> Tokens {
        Tokens {
            input,
            cached,
            output,
        }
    }

    fn of_task_1(
        sessions: &[Arc<Session>],
        transcripts: &[(&str, Vec<AnswerUsage>)],
    ) -> TaskTokens {
        add_up(
            sessions,
            |session| session.linked_issue_number == Some(1),
            |_, _, id| {
                let found = transcripts.iter().find(|(name, _)| *name == id)?;
                Some(ConversationUsage {
                    answers: found.1.clone(),
                    complete: id != "partly told",
                })
            },
        )
    }

    #[test]
    fn a_task_adds_up_its_agents_and_conversations_and_says_what_is_unknown() {
        let mut other_tool = Session::clone(&session("grok", 1, 40, &["g"]));
        other_tool.agent_id = AgentId::Custom("grok".into());
        let mut refused = Session::clone(&session("refused", 1, 50, &[]));
        refused.agent_session_id = None;
        let sessions = [
            session("maker", 1, 0, &["first", "second"]),
            session("reviewer", 1, 30, &["review"]),
            session("cleaned", 1, 35, &["gone"]),
            session("other task", 2, 0, &["elsewhere"]),
            Arc::new(other_tool),
            Arc::new(refused),
        ];
        let total = of_task_1(
            &sessions,
            &[
                (
                    "first",
                    vec![answer(1, 1, 10, 100, 5), answer(2, 2, 1, 110, 5)],
                ),
                ("second", vec![answer(10, 3, 20, 200, 7)]),
                ("review", vec![answer(31, 4, 30, 300, 9)]),
                ("elsewhere", vec![answer(1, 5, 999, 999, 999)]),
            ],
        );
        assert_eq!(total.tokens, tokens(61, 710, 26));
        assert_eq!((total.conversations, total.unknown), (5, 2));
        assert_eq!((total.restarts, total.read_again), (2, 220 + 330));
        assert_eq!(total.agents["maker"].tokens, tokens(31, 410, 17));
        assert!(!total.agents["maker"].unknown);
        assert_eq!(total.agents["reviewer"].tokens, tokens(30, 300, 9));
        assert!(total.agents["cleaned"].unknown);
        assert!(total.agents["grok"].unknown);
        assert!(!total.agents["refused"].unknown);
        assert!(!total.agents.contains_key("other task"));
    }

    #[test]
    fn a_conversation_that_is_told_in_part_counts_and_is_named() {
        let sessions = [session("one", 1, 0, &["partly told"])];
        let total = of_task_1(&sessions, &[("partly told", vec![answer(1, 1, 5, 6, 7)])]);
        assert_eq!(total.tokens, tokens(5, 6, 7));
        assert_eq!((total.conversations, total.unknown), (1, 1));
        assert!(total.agents["one"].unknown);
    }

    #[test]
    fn a_kept_or_copied_conversation_counts_each_answer_once_for_the_task_it_was_for() {
        let sessions = [
            session("task 1", 1, 0, &["kept"]),
            session("task 2", 2, 20, &["kept"]),
            session("task 1 again", 1, 40, &["kept"]),
            session("other account", 1, 60, &["copy"]),
        ];
        let kept = vec![
            answer(1, 1, 1, 0, 1),
            answer(21, 2, 10, 0, 10),
            answer(41, 3, 100, 0, 100),
        ];
        let mut copy = kept.clone();
        copy.push(answer(61, 4, 1000, 0, 1000));
        let total = of_task_1(&sessions, &[("kept", kept), ("copy", copy)]);
        assert_eq!(total.tokens, tokens(1101, 0, 1101));
        assert_eq!(total.agents["task 1"].tokens, tokens(1, 0, 1));
        assert_eq!(total.agents["task 1 again"].tokens, tokens(100, 0, 100));
        assert_eq!(total.agents["other account"].tokens, tokens(1000, 0, 1000));
        assert_eq!((total.restarts, total.read_again), (1, 1000));
        assert_eq!((total.conversations, total.unknown), (2, 0));
    }

    #[test]
    fn the_transcripts_of_a_task_and_of_its_subagents_are_read() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _claude = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path().join(".claude"));
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let line = |id: &str, output: u64| {
            serde_json::json!({"type": "assistant", "timestamp": "2026-12-26T00:05:00Z",
                "message": {"id": id, "usage": {"input_tokens": 1, "output_tokens": output,
                    "cache_read_input_tokens": 2, "cache_creation_input_tokens": 3}}})
            .to_string()
                + "\n"
        };
        let transcripts = home.path().join(".claude/projects/project");
        std::fs::create_dir_all(transcripts.join("c-1/subagents")).unwrap();
        std::fs::write(transcripts.join("c-1.jsonl"), line("m-1", 10)).unwrap();
        std::fs::write(
            transcripts.join("c-1/subagents/agent-1.jsonl"),
            line("m-2", 100),
        )
        .unwrap();
        let mut own = Session::clone(&session("s-1", 1, 0, &["c-1"]));
        own.worktree_path = project.clone();
        own.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();

        let total = read(&project, 1).unwrap();
        assert_eq!(total.tokens, tokens(2, 10, 110));
        assert_eq!((total.conversations, total.unknown), (1, 0));
        assert_eq!(read(&project, 2).unwrap(), TaskTokens::default());
    }
}
