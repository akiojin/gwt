//! What agents and the Project Manager put on record about one task, for the
//! conversation of that task, with the question it waits with (SPEC
//! task-conversation-screen FR-005, FR-016).

use std::collections::{HashMap, HashSet};

use gwt_core::{
    coordination::{BoardDiscussionAct, BoardEntry},
    timestamp::UtcTimestamp,
};

use super::*;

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
        let reply = move |entries, question, error| {
            OutboundEvent::reply(
                &client_id,
                BackendEvent::TaskNotes {
                    request_id,
                    issue_number,
                    entries,
                    question,
                    error,
                },
            )
        };
        let worker_reply = reply.clone();
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let spawn = self.blocking_tasks.try_spawn(move || {
            // Each is shown as far as it can be read; `error` says that what is
            // missing is not known to be gone.
            let (entries, mut error) =
                match gwt::board_provider::load_entries_since(&project_root, UtcTimestamp::MIN) {
                    Ok(entries) => (task_entries(&entries, issue_number), None),
                    Err(error) => (Vec::new(), Some(error.to_string())),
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
            proxy.send(UserEvent::Dispatch(vec![worker_reply(
                entries, question, error,
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(Vec::new(), None, Some(error.to_string()))],
        }
    }
}

/// The threads in which any post names the task, whole, with the posts that
/// closed one of their questions from elsewhere.
fn task_entries(entries: &[BoardEntry], issue_number: u64) -> Vec<BoardEntry> {
    let parents: HashMap<&str, &str> = entries
        .iter()
        .filter_map(|entry| Some((entry.id.as_str(), entry.parent_id.as_deref()?)))
        .collect();
    let known: HashSet<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    let root_of = |entry: &BoardEntry| {
        let mut seen = HashSet::new();
        let mut id = known.get(entry.id.as_str()).copied().unwrap_or_default();
        while let Some(parent) = parents.get(id).copied().filter(|id| known.contains(id)) {
            if !seen.insert(id) {
                break;
            }
            id = parent;
        }
        id
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::coordination::{AuthorKind, BoardEntryKind, QuestionEnding};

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
}
