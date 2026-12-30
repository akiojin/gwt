//! An agent that is called into a discussion answers before it goes on (the
//! agent-seat-and-conversation specification, FR-017 and FR-040 to FR-042).
//!
//! The Board records whose word an open question or disagreement waits for.
//! While it waits for the agent of an Issue, the implementation is interrupted;
//! that is read from the record and stored nowhere else. The seat, its
//! reservation and its process stay as they are, so the implementation goes on
//! under the same reservation once the agent answered or the thread was closed.
//!
//! The hooks of the agent itself look: at most two small files are asked for
//! their time until something new was said.

use std::{
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use gwt_agent::Session;
use gwt_core::coordination::{self, BoardDiscussionStore};
use serde::{Deserialize, Serialize};

/// How much of a post is repeated; `board.show` has the rest.
const EXCERPT_CHARS: usize = 1500;

/// What one Session was told, by the post that called it.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Told {
    /// The record it was read from, and how new that was.
    #[serde(default)]
    index: PathBuf,
    #[serde(default)]
    read_at: Option<SystemTime>,
    /// Posts it was told about while the thread waits for it.
    #[serde(default)]
    told: Vec<String>,
    /// Those for which the end of a turn was held already.
    #[serde(default)]
    held: Vec<String>,
}

/// A thread that waits for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingThread {
    /// The post that opened it.
    pub thread_id: String,
    /// The post that called the agent.
    pub called_by_entry: String,
    pub called_by: String,
}

/// What waits for the agent of `session`, oldest first. A person talks with one
/// that has no Issue, or it is the Project Manager.
pub fn waiting_for(store: &BoardDiscussionStore, session: &Session) -> Vec<WaitingThread> {
    if session.linked_issue_number.is_none() || session.review_dispatch {
        return Vec::new();
    }
    store
        .calls_for(&session.id, &session.branch)
        .map(|(thread_id, call)| WaitingThread {
            thread_id: thread_id.to_string(),
            called_by_entry: call.entry_id.clone(),
            called_by: call.by.clone(),
        })
        .collect()
}

/// The record of `root`. `None` when it cannot be read, or when nobody ever
/// asked anything there: then nothing is written for it either.
pub fn recorded(root: &Path) -> Option<BoardDiscussionStore> {
    modified(&coordination::coordination_discussion_index_path(root))?;
    coordination::load_discussion_store(root)
        .inspect_err(|error| tracing::warn!(%error, "cannot tell who is called into a discussion"))
        .ok()
}

/// Which of the agents of `sessions` answer a discussion first.
pub fn paused(root: &Path, sessions: &[String]) -> Vec<crate::PausedAgent> {
    let Some(store) = recorded(root).filter(BoardDiscussionStore::awaits_anyone) else {
        return Vec::new();
    };
    let folder = gwt_core::paths::gwt_sessions_dir();
    sessions
        .iter()
        .filter_map(|id| {
            let session = Session::load(&folder.join(format!("{id}.toml"))).ok()?;
            let thread = waiting_for(&store, &session).into_iter().next()?;
            let entry = coordination::load_board_entry(root, &thread.thread_id);
            let about = entry.ok().flatten().map(|entry| {
                let title = entry.title.filter(|title| !title.trim().is_empty());
                title.unwrap_or_else(|| entry.body.lines().next().unwrap_or_default().to_string())
            });
            Some(crate::PausedAgent {
                session_id: id.clone(),
                asked_by: thread.called_by,
                about: about.unwrap_or_default(),
            })
        })
        .collect()
}

fn told_path(session_id: &str) -> io::Result<PathBuf> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    Ok(gwt_core::paths::gwt_sessions_dir()
        .join("handovers")
        .join(format!("{session_id}.calls.json")))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|it| it.modified()).ok()
}

/// What the agent of `session_id` is told during its turn: once for each post
/// that calls it.
pub(crate) fn look(session_id: Option<&str>) -> Option<String> {
    let session_id = session_id.map(str::trim).filter(|id| !id.is_empty())?;
    check(session_id, false).unwrap_or_else(|error| {
        tracing::warn!(%error, "calls into a discussion could not be read");
        None
    })
}

/// Why the turn of `session_id` does not end yet: once for each post that calls
/// it. An agent that cannot answer is not held a second time.
pub(crate) fn holds_stop(session_id: Option<&str>) -> Option<String> {
    let session_id = session_id.map(str::trim).filter(|id| !id.is_empty())?;
    check(session_id, true).unwrap_or_else(|error| {
        tracing::warn!(%error, "calls into a discussion could not be read");
        None
    })
}

fn check(session_id: &str, turn_ends: bool) -> io::Result<Option<String>> {
    let path = told_path(session_id)?;
    let mut told: Told = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let known = !told.index.as_os_str().is_empty();
    // Nothing new was said, and nothing it was told about is left to hold.
    if known && modified(&told.index) == told.read_at && (!turn_ends || told.told == told.held) {
        return Ok(None);
    }
    let session =
        Session::load(&gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")))?;
    let root = session
        .project_state_root
        .clone()
        .unwrap_or_else(|| session.worktree_path.clone());
    told.index = coordination::coordination_discussion_index_path(&root);
    // Before it is read: what is written meanwhile is read the next time.
    told.read_at = modified(&told.index);
    // Without the file nobody ever asked anything here.
    let waiting = if told.read_at.is_some() {
        let store = coordination::load_discussion_store(&root).map_err(io::Error::other)?;
        waiting_for(&store, &session)
    } else {
        Vec::new()
    };
    let calls: Vec<String> = waiting
        .iter()
        .map(|thread| thread.called_by_entry.clone())
        .collect();
    told.told.retain(|id| calls.contains(id));
    told.held.retain(|id| calls.contains(id));
    let done = if turn_ends { &told.held } else { &told.told };
    let new: Vec<_> = waiting
        .iter()
        .filter(|thread| !done.contains(&thread.called_by_entry))
        .collect();
    let text = (!new.is_empty()).then(|| message(&root, &new));
    told.told.clone_from(&calls);
    if turn_ends {
        told.held = calls;
    }
    std::fs::create_dir_all(path.parent().expect("the handover folder"))?;
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&told)?)?;
    Ok(text)
}

fn message(root: &Path, waiting: &[&WaitingThread]) -> String {
    let mut text = String::from(
        "# You are called into a discussion\n\n\
         Your implementation is interrupted until you answered. Leave your files as they are, \
         also what is not committed; your seat and this Issue stay yours. Answer now, before the \
         next step of your work: read what the answer needs, then post it with `board.post` and \
         `params.parent` naming the thread. Someone you ask back is called with \
         `params.mentions:[\"session:<id>\"]`. Then go on with your implementation where you were.",
    );
    for thread in waiting {
        text.push_str(&format!("\n\n## Thread {}", thread.thread_id));
        quote(&mut text, root, &thread.thread_id, None);
        if thread.called_by_entry != thread.thread_id {
            quote(
                &mut text,
                root,
                &thread.called_by_entry,
                Some(&thread.called_by),
            );
        }
    }
    text
}

fn quote(text: &mut String, root: &Path, entry_id: &str, by: Option<&str>) {
    let mut entry = match coordination::load_board_entry(root, entry_id) {
        Ok(Some(entry)) => entry,
        // The call stands without its text.
        _ => {
            text.push_str(&format!(
                "\n\nPost {entry_id} could not be read here; `board.show` lists it."
            ));
            return;
        }
    };
    crate::request_task_sharing::questions::hide_held(root, std::slice::from_mut(&mut entry));
    text.push_str(&format!(
        "\n\n{} wrote{}:\n",
        by.unwrap_or(&entry.author),
        entry
            .title
            .as_deref()
            .map(|title| format!(" “{title}”"))
            .unwrap_or_default()
    ));
    let body: String = entry.body.chars().take(EXCERPT_CHARS).collect();
    for line in body.lines() {
        text.push_str(&format!("\n> {line}"));
    }
    if body.len() < entry.body.len() {
        text.push_str("\n> …\n\nThe rest is in `board.show`.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_agent::AgentId;
    use gwt_core::coordination::{
        post_entry, AuthorKind, BoardDiscussionAct, BoardEntry, BoardEntryKind, QuestionEnding,
    };

    /// agent-seat-and-conversation AC-006, AC-020.
    #[test]
    fn a_called_agent_is_told_at_work_and_goes_back_to_it() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let seat = |issue: Option<u64>, branch: &str| {
            let mut session = Session::new(worktree.path(), branch, AgentId::ClaudeCode);
            session.linked_issue_number = issue;
            session.save(&sessions).unwrap();
            session
        };
        let called = seat(Some(41), "work/issue-41");
        let person = seat(None, "work/talk");
        let id = Some(called.id.as_str());
        assert!(look(id).is_none(), "nobody asked anything yet");
        assert!(holds_stop(id).is_none());

        let post = |kind, body: &str, parent: Option<&BoardEntry>, from: Option<&Session>, act| {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "codex",
                kind,
                body,
                None,
                parent.map(|it| it.id.clone()),
                vec![],
                vec![],
            );
            entry.discussion = act;
            match from {
                Some(session) => {
                    entry.origin_session_id = Some(session.id.clone());
                    entry.origin_branch = Some(session.branch.clone());
                }
                None => {
                    entry.mentions = [&called.id, &person.id]
                        .map(|id| format!("session:{id}").parse().unwrap())
                        .to_vec();
                }
            }
            post_entry(worktree.path(), entry.clone()).unwrap();
            entry
        };
        let ask = post(
            BoardEntryKind::Question,
            "Which of the two\nfolders holds it?",
            None,
            None,
            Some(BoardDiscussionAct::AskQuestion),
        );
        let told = look(id).unwrap();
        assert!(
            told.contains("Your implementation is interrupted"),
            "{told}"
        );
        assert!(told.contains(&ask.id), "{told}");
        assert!(told.contains("> folders holds it?"), "{told}");
        assert!(look(id).is_none(), "once for each call");
        assert!(look(Some(&person.id)).is_none(), "a person talks with it");
        assert!(holds_stop(id).unwrap().contains(&ask.id));
        assert!(holds_stop(id).is_none(), "a turn is held once");

        let interrupted = || {
            let store = coordination::load_discussion_store(worktree.path()).unwrap();
            waiting_for(&store, &called)
        };
        assert_eq!(interrupted()[0].thread_id, ask.id);
        let paused = || paused(worktree.path(), &[person.id.clone(), called.id.clone()]);
        assert_eq!(
            paused(),
            [crate::PausedAgent {
                session_id: called.id.clone(),
                asked_by: "codex".into(),
                about: "Which of the two".into(),
            }]
        );
        let reservation = sessions.join(format!("{}.toml", called.id));
        let before = std::fs::read(&reservation).unwrap();
        post(
            BoardEntryKind::Impact,
            "The first one.",
            Some(&ask),
            Some(&called),
            None,
        );
        assert!(interrupted().is_empty(), "the implementation goes on");
        assert!(paused().is_empty());
        assert!(look(id).is_none());
        assert!(holds_stop(id).is_none());

        let again = post(
            BoardEntryKind::Impact,
            "And the second?",
            Some(&ask),
            None,
            None,
        );
        let held = holds_stop(id).unwrap();
        assert!(held.contains("> And the second?"), "{held}");
        assert_eq!(interrupted()[0].called_by_entry, again.id);
        assert!(look(id).is_none(), "it was told at the end of its turn");
        post(
            BoardEntryKind::Status,
            "Settled.",
            None,
            Some(&person),
            Some(BoardDiscussionAct::CloseQuestion {
                question_id: ask.id.clone(),
                ending: QuestionEnding::Withdrawn,
                evidence: vec![],
            }),
        );
        assert!(interrupted().is_empty(), "a closed thread waits for nobody");
        assert!(holds_stop(id).is_none());
        assert_eq!(std::fs::read(&reservation).unwrap(), before);
        assert!(look(Some("../elsewhere")).is_none());
        assert!(look(None).is_none());
    }

    /// multi-agent-discussion-mode AC-022.
    #[test]
    fn findings_and_instructions_of_a_discussion_call_only_the_agent_they_name() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let [named, other] = [41, 42].map(|issue| {
            let mut session = Session::new(
                worktree.path(),
                format!("work/issue-{issue}"),
                AgentId::ClaudeCode,
            );
            session.linked_issue_number = Some(issue);
            session.save(&sessions).unwrap();
            session
        });
        let post = |kind, parent: Option<&BoardEntry>, names: bool, act| {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "codex",
                kind,
                "The second folder holds it; measure it again.",
                None,
                parent.map(|it| it.id.clone()),
                vec![],
                vec![],
            );
            entry.discussion = act;
            if names {
                entry.mentions = vec![format!("session:{}", named.id).parse().unwrap()];
            }
            post_entry(worktree.path(), entry.clone()).unwrap();
            entry
        };
        let question = post(
            BoardEntryKind::Question,
            None,
            true,
            Some(BoardDiscussionAct::AskQuestion),
        );
        post(BoardEntryKind::Impact, Some(&question), false, None);
        let instruction = post(BoardEntryKind::Request, Some(&question), true, None);

        let store = coordination::load_discussion_store(worktree.path()).unwrap();
        assert_eq!(
            waiting_for(&store, &named)[0].called_by_entry,
            instruction.id
        );
        assert!(look(Some(&named.id)).is_some());
        assert!(waiting_for(&store, &other).is_empty());
        assert_eq!(look(Some(&other.id)), None);
        assert_eq!(holds_stop(Some(&other.id)), None);
    }
}
