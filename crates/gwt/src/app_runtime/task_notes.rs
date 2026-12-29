//! What agents and the Project Manager put on record about one task, for the
//! conversation of that task, with the question it waits with (SPEC
//! task-conversation-screen FR-005, FR-016), and what the user answers there
//! (FR-029).

use std::collections::{HashMap, HashSet};

use gwt_core::{
    coordination::{
        AuthorKind, BoardConclusion, BoardDiscussionAct, BoardDiscussionStore, BoardEntry,
        BoardEntryDraft, BoardEntryKind, BoardMention, BoardMentionTargetKind, ConclusionCheck,
    },
    timestamp::UtcTimestamp,
};

use super::*;

/// What the user answered about a task, the oldest first. A record that cannot
/// be read is told where the waiting question is read.
fn answers_of(project_root: &Path, issue_number: u64) -> Vec<gwt::TaskAnswer> {
    let items = gwt_core::decision_queue::list(project_root, Some(issue_number), true);
    let mut answers: Vec<_> = items
        .unwrap_or_default()
        .into_iter()
        .filter(|item| {
            item.status == gwt_core::decision_queue::DecisionStatus::Answered
                && item.kind.reaches_user()
        })
        .filter_map(|item| {
            let said = item.answer?;
            Some(gwt::TaskAnswer {
                id: item.id,
                question: item.question,
                answer: said.text,
                by: said.by,
                at: said.answered_at,
            })
        })
        .collect();
    answers.sort_by_key(|answer| answer.at);
    answers
}

/// What the agents of the task decided without asking, with what its pull
/// request says of it (FR-086).
fn own_decisions(
    project_root: &Path,
    issue_number: u64,
    entries: &[BoardEntry],
) -> std::io::Result<gwt::own_decisions::OwnDecisions> {
    let items = gwt::own_decisions::in_entries(entries)?.remove(&issue_number);
    Ok(gwt::own_decisions::OwnDecisions {
        items: items.unwrap_or_default(),
        pull_request: gwt::work_results::own_decisions_said(project_root, issue_number)?,
    })
}

impl AppRuntime {
    /// The whole history is read, off the event loop (Issue #4406): a task's
    /// first posts can be older than what the Board keeps at hand.
    pub(super) fn load_task_notes_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: u64,
    ) -> Vec<OutboundEvent> {
        let reply = move |entries,
                          (question, answers),
                          (disagreements, conclusions, paused),
                          unsent,
                          own_decisions: Option<gwt::own_decisions::OwnDecisions>,
                          error| {
            OutboundEvent::reply(
                &client_id,
                BackendEvent::TaskNotes {
                    request_id,
                    issue_number,
                    entries,
                    question,
                    answers,
                    disagreements,
                    conclusions,
                    paused,
                    unsent,
                    own_decisions: own_decisions.map(Box::new),
                    error,
                },
            )
        };
        let worker_reply = reply.clone();
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let sessions: Vec<String> = self
            .active_agent_sessions
            .values()
            .filter(|session| session.tab_id == context.tab_id)
            .map(|session| session.session_id.clone())
            .collect();
        let spawn = self.blocking_tasks.try_spawn(move || {
            // Each is shown as far as it can be read; `error` says that what is
            // missing is not known to be gone.
            let (entries, own_decisions, mut error) =
                match gwt::board_provider::load_entries_since(&project_root, UtcTimestamp::MIN) {
                    Ok(entries) => match own_decisions(&project_root, issue_number, &entries) {
                        Ok(own) => (task_entries(&entries, issue_number), Some(own), None),
                        Err(error) => (
                            task_entries(&entries, issue_number),
                            None,
                            Some(error.to_string()),
                        ),
                    },
                    Err(error) => (Vec::new(), None, Some(error.to_string())),
                };
            let question = match gwt::pm_current::load_decisions(&project_root) {
                Some(queue) => queue
                    .items
                    .into_iter()
                    .find(|item| item.issue == Some(issue_number))
                    .map(Box::new),
                None => {
                    error.get_or_insert_with(|| "The questions could not be read.".to_string());
                    None
                }
            };
            let answers = answers_of(&project_root, issue_number);
            let settled = match gwt_core::coordination::load_discussion_store(&project_root) {
                Ok(store) => (
                    open_disagreements(&store, &entries),
                    conclusions(&store, &entries),
                    gwt::discussion_call::paused(&project_root, &sessions),
                ),
                Err(failed) => {
                    error.get_or_insert_with(|| failed.to_string());
                    Default::default()
                }
            };
            let unsent = gwt::board_discussions::unsent(&project_root, &entries);
            proxy.send(UserEvent::Dispatch(vec![worker_reply(
                entries,
                (question, answers),
                settled,
                unsent,
                own_decisions,
                error,
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(
                Vec::new(),
                (None, Vec::new()),
                Default::default(),
                Vec::new(),
                None,
                Some(error.to_string()),
            )],
        }
    }

    /// The answer joins the thread as the user's own words and names the agents
    /// that wrote there, so the ones that rest are told (FR-029).
    pub(super) fn reply_to_task_note_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: u64,
        note_id: String,
        text: String,
    ) -> Vec<OutboundEvent> {
        let reply = move |error| {
            OutboundEvent::reply(
                &client_id,
                BackendEvent::TaskNoteReply {
                    request_id,
                    issue_number,
                    error,
                },
            )
        };
        let worker_reply = reply.clone();
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let spawn = self.blocking_tasks.try_spawn(move || {
            let error = post_task_reply(&project_root, issue_number, &note_id, text).err();
            proxy.send(UserEvent::Dispatch(vec![worker_reply(error)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(Some(error))],
        }
    }
}

fn post_task_reply(
    project_root: &Path,
    issue_number: u64,
    note_id: &str,
    text: String,
) -> Result<(), String> {
    if text.trim().is_empty() || text.contains('\0') {
        return Err("Write something for the agents to read first.".into());
    }
    if text.len() > super::session_history::MAX_MESSAGE_BYTES {
        return Err("This text is too long. Put it in a file and name the file.".into());
    }
    let entries = gwt::board_provider::load_entries_since(project_root, UtcTimestamp::MIN)
        .map_err(|error| error.to_string())?;
    let roots = thread_roots(&entries);
    let noted = task_entries(&entries, issue_number);
    let Some(note) = noted.iter().find(|entry| entry.id == note_id) else {
        return Err("This message is not on record for this task any more.".into());
    };
    let thread = roots.get(note_id);
    let mentions: Vec<_> = entries
        .iter()
        .filter(|entry| roots.get(entry.id.as_str()) == thread)
        .filter_map(|entry| entry.origin_session_id.as_deref())
        .map(|session| BoardMention::new(BoardMentionTargetKind::Session, session))
        .collect();
    let mentions = gwt_core::coordination::normalize_board_mentions(&mentions);
    let mut draft = BoardEntryDraft::new(AuthorKind::User, "You", BoardEntryKind::Request, text);
    draft.parent_id = Some(note.id.clone());
    draft.related_owners = vec![format!("#{issue_number}")];
    // Whoever reads the message reads its answer, and so does everyone named.
    if let Some(first) = note.audience.first() {
        draft.audience = note.audience.clone();
        draft.audience.extend(
            gwt::board_audience::post_audience_for_gui(project_root, &mentions, Some(first), false)
                .map_err(|error| error.to_string())?
                .unwrap_or_default(),
        );
    }
    draft.mentions = mentions;
    let entry = draft.finalize().map_err(|error| error.to_string())?;
    let snapshot =
        gwt::board_provider::post_entry(project_root, entry).map_err(|error| error.to_string())?;
    super::board::publish_board_change(project_root, snapshot.board.entries.len());
    Ok(())
}

/// The first post of the thread each post is in.
fn thread_roots(entries: &[BoardEntry]) -> HashMap<&str, &str> {
    let known: HashSet<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    let parents: HashMap<&str, &str> = entries
        .iter()
        .filter_map(|entry| Some((entry.id.as_str(), entry.parent_id.as_deref()?)))
        .filter(|(_, parent)| known.contains(parent))
        .collect();
    known
        .iter()
        .map(|&id| {
            let mut seen = HashSet::new();
            let mut root = id;
            while let Some(&parent) = parents.get(root) {
                if !seen.insert(root) {
                    break;
                }
                root = parent;
            }
            (id, root)
        })
        .collect()
}

/// The threads in which any post names the task, whole, with the posts that
/// closed one of their questions from elsewhere.
fn task_entries(entries: &[BoardEntry], issue_number: u64) -> Vec<BoardEntry> {
    let roots = thread_roots(entries);
    let root_of = |entry: &BoardEntry| roots[entry.id.as_str()];
    let names_task = |entry: &BoardEntry| {
        entry
            .related_owners
            .iter()
            .any(|owner| owner.trim().trim_start_matches('#').parse() == Ok(issue_number))
    };
    let threads: HashSet<&str> = entries
        .iter()
        .filter(|entry| names_task(entry))
        .map(root_of)
        .collect();
    entries
        .iter()
        .filter(|entry| {
            threads.contains(root_of(entry))
                || matches!(&entry.discussion, Some(BoardDiscussionAct::CloseQuestion { question_id, .. })
                    if threads.contains(question_id.as_str()))
        })
        .cloned()
        .collect()
}

fn open_disagreements(
    store: &BoardDiscussionStore,
    entries: &[BoardEntry],
) -> Vec<gwt::TaskDisagreement> {
    store
        .open_disagreements()
        .filter(|item| entries.iter().any(|entry| entry.id == item.entry_id))
        .map(|item| gwt::TaskDisagreement {
            entry_id: item.entry_id.clone(),
            stalled: item.is_stalled(),
        })
        .collect()
}

/// What an agent concluded about the task, and who confirmed it
/// (multi-agent-discussion-mode FR-061). One that was replaced is history.
fn conclusions(store: &BoardDiscussionStore, entries: &[BoardEntry]) -> Vec<gwt::TaskConclusion> {
    let by = |item: &BoardConclusion, result| -> Vec<String> {
        let checks = item.checks.iter().filter(|check| check.result == result);
        checks.map(|check| check.author.clone()).collect()
    };
    store
        .conclusions
        .iter()
        .filter(|item| entries.iter().any(|entry| entry.id == item.entry_id))
        .map(|item| gwt::TaskConclusion {
            entry_id: item.entry_id.clone(),
            state: store.state_of(item),
            agreed: by(item, ConclusionCheck::Agrees),
            differed: by(item, ConclusionCheck::Differs),
            open_points: item.open_points.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::coordination::{AuthorKind, BoardEntryKind, DisagreementEnding, QuestionEnding};

    fn post(id: &str, owner: Option<&str>, parent: Option<&str>) -> BoardEntry {
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Question,
            id,
            None,
            parent.map(str::to_string),
            Vec::new(),
            owner.map(str::to_string).into_iter().collect(),
        );
        entry.id = id.to_string();
        entry
    }

    #[test]
    fn a_task_gets_its_own_threads_whole_and_the_answers_given_elsewhere() {
        let mut closing = post("closing", None, None);
        closing.discussion = Some(BoardDiscussionAct::CloseQuestion {
            question_id: "asked".into(),
            ending: QuestionEnding::Withdrawn,
            evidence: Vec::new(),
        });
        let entries = [
            post("other", Some("#8"), None),
            post("asked", Some("#7"), None),
            post("reply", None, Some("asked")),
            post("plain", None, None),
            post("named-in-reply", Some("7"), Some("plain")),
            post("lost-parent", Some("#7"), Some("gone")),
            post("loop-a", Some("#8"), Some("loop-b")),
            post("loop-b", None, Some("loop-a")),
            closing,
        ];
        let ids: Vec<_> = task_entries(&entries, 7)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            ids,
            [
                "asked",
                "reply",
                "plain",
                "named-in-reply",
                "lost-parent",
                "closing"
            ]
        );
        assert!(task_entries(&entries, 70).is_empty());
    }

    #[test]
    fn a_task_names_its_disagreements_until_somebody_ends_them() {
        let said = |id: &str, author: &str, parent: Option<&str>, act| {
            let mut entry = post(id, Some("#7"), parent);
            entry.author = author.into();
            entry.discussion = act;
            entry
        };
        let opening = |id| {
            let act = BoardDiscussionAct::OpenDisagreement {
                finding_ids: ["left".into(), "right".into()],
            };
            said(id, "a", None, Some(act))
        };
        let mut entries = vec![
            opening("stuck"),
            said("1", "b", Some("stuck"), None),
            said("2", "a", Some("stuck"), None),
            said("3", "b", Some("stuck"), None),
            said("4", "a", Some("stuck"), None),
            opening("fresh"),
            opening("ended"),
        ];
        entries.push(said(
            "end",
            "b",
            Some("ended"),
            Some(BoardDiscussionAct::CloseDisagreement {
                disagreement_id: "ended".into(),
                ending: DisagreementEnding::Corrected,
                evidence: vec!["the log".into()],
            }),
        ));
        let store = BoardDiscussionStore::from_entries(&entries);
        let mut found: Vec<_> = open_disagreements(&store, &entries)
            .into_iter()
            .map(|item| (item.entry_id, item.stalled))
            .collect();
        found.sort();
        assert_eq!(found, [("fresh".into(), false), ("stuck".into(), true)]);
        assert!(open_disagreements(&store, &[]).is_empty());
    }

    #[test]
    fn a_task_says_which_conclusions_another_agent_confirmed() {
        use gwt_core::coordination::{BoardConclusionAct, ConclusionState};
        let said = |id: &str, author: &str, act| {
            let mut entry = post(id, Some("#7"), None);
            entry.author = author.into();
            entry.conclusion = Some(act);
            entry
        };
        let states = |id: &str| BoardConclusionAct::Propose {
            evidence: vec!["a.rs:1".into()],
            open_points: vec![format!("{id} on Windows")],
            replaces: None,
        };
        let check = |id: &str, result| BoardConclusionAct::Check {
            conclusion_id: id.into(),
            result,
            evidence: vec!["b.rs:2".into()],
        };
        let entries = [
            said("alone", "codex", states("alone")),
            said("own", "codex", check("alone", ConclusionCheck::Agrees)),
            said("both", "codex", states("both")),
            said("yes", "claude", check("both", ConclusionCheck::Agrees)),
        ];
        let store = BoardDiscussionStore::from_entries(&entries);
        let found = conclusions(&store, &entries);
        let states: Vec<_> = found.iter().map(|it| (&*it.entry_id, it.state)).collect();
        assert_eq!(
            states,
            [
                ("alone", ConclusionState::Alone),
                ("both", ConclusionState::Agreed)
            ]
        );
        assert_eq!(found[1].agreed, ["claude"]);
        assert_eq!(found[1].open_points, ["both on Windows"]);
        assert!(conclusions(&store, &[]).is_empty());
    }
}
