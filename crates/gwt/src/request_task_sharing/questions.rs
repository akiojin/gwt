//! Questions the PM of one person puts to another person of the repository.
//!
//! They are Board posts, so the question, its answers and its ending stay on
//! record in the Discussion of their Issue. Unlike a question among the agents
//! of one machine, which is shared once it is closed, this one leaves at once:
//! whoever has to answer it reads it there.
//!
//! Two PMs answering each other would use up both people's limits, so the
//! agents get [`PERSON_QUESTION_REPLIES`] posts, and more only after a person
//! wrote in the thread.

use std::{
    io,
    path::{Path, PathBuf},
};

use gwt_core::{
    coordination::{
        self, AuthorKind, BoardDiscussionAct, BoardEntry, BoardEntryDraft, BoardEntryKind,
        BoardMention, BoardMentionTargetKind, BoardOrigin, BoardQuestion, PersonQuestion,
        PersonThread, QuestionEnding, PERSON_QUESTION_REPLIES,
    },
    timestamp::UtcTimestamp,
};
use gwt_github::{issue_auto_claim::is_account, IssueClient};
use serde::{Deserialize, Serialize};

use super::record::{self, Spent};
use crate::{
    board_discussions::{self, Reason},
    board_read_receipts::project_store,
};

const MAX_TEXT_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionAction {
    Ask {
        /// The GitHub account of the person.
        to: String,
        text: String,
        #[serde(default)]
        issue: Option<u64>,
    },
    /// Answer the question, or ask back.
    Answer { question: String, text: String },
    /// Only the side that asked ends a question.
    Close {
        question: String,
        ending: QuestionEnding,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuestionsView {
    pub schema_version: u32,
    /// Whether questions can leave this machine at all.
    pub sharing: bool,
    /// The person stopped the questions, of this project or of all.
    pub stopped: bool,
    /// `PUBLIC` when everybody can read them.
    pub visibility: Option<String>,
    /// Open ones that this person asked or is asked, oldest first.
    pub questions: Vec<QuestionView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuestionView {
    pub id: String,
    pub issue: Option<u64>,
    /// Absent when this machine asked.
    pub from: Option<String>,
    pub to: String,
    /// Absent when GitHub did not say who this person is.
    pub to_this_person: Option<bool>,
    pub asked_at: UtcTimestamp,
    pub text: String,
    pub replies: Vec<ReplyView>,
    /// Posts the agents of both sides may still add. A person's comment in the
    /// thread starts the count again.
    pub agent_replies_left: usize,
    /// The last word came from the other side.
    pub waits_for_this_side: bool,
    /// What the answers of this side used of this person's plan. Absent for a
    /// question of this person, and while nothing is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spent: Option<Spent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplyView {
    pub id: String,
    /// Absent for a post of this machine.
    pub from: Option<String>,
    /// A person wrote it, not an agent.
    pub by_person: bool,
    pub at: UtcTimestamp,
    pub text: String,
}

fn stop_file(root: &Path) -> PathBuf {
    project_store(root).join("project-state/team-questions-stopped")
}

/// One for every project of this machine, whatever each project says itself.
fn stop_all_file() -> PathBuf {
    gwt_core::paths::gwt_home().join("team-questions-stopped")
}

/// Whether the person stopped the questions, of this project or of all. Nothing
/// leaves this machine then, not even what already waited to be sent.
pub(crate) fn is_stopped(root: &Path) -> bool {
    all_are_stopped() || project_is_stopped(root)
}

pub(crate) fn project_is_stopped(root: &Path) -> bool {
    // What cannot be told does not go out.
    stop_file(root).try_exists().unwrap_or(true)
}

pub(crate) fn all_are_stopped() -> bool {
    stop_all_file().try_exists().unwrap_or(true)
}

/// Only the screen calls this: no command of an agent starts them again. The
/// file is there or not, so it survives a restart and is never half-written.
pub(crate) fn set_stopped(root: &Path, stopped: bool) -> io::Result<()> {
    write_stop(stop_file(root), stopped)
}

/// As [`set_stopped`], for every project. What a project says itself stays.
pub(crate) fn set_all_stopped(stopped: bool) -> io::Result<()> {
    write_stop(stop_all_file(), stopped)
}

fn write_stop(path: PathBuf, stopped: bool) -> io::Result<()> {
    if stopped {
        std::fs::create_dir_all(path.parent().expect("the folder of the stop"))?;
        return gwt_core::atomic_file::write_atomic(&path, b"stopped by the person\n");
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The account of this person. `None` while gwt writes as its GitHub App: that
/// name says nothing about whose machine this is.
pub(crate) fn person<C: IssueClient + ?Sized>(client: &C) -> Option<String> {
    client
        .authenticated_login()
        .ok()
        .flatten()
        .filter(|login| !login.ends_with("[bot]"))
}

/// From this machine's copy of the Board. `me` asks GitHub for the account of
/// this person, and is not called while no question is open.
pub(crate) fn read(
    root: &Path,
    me: impl FnOnce() -> Option<String>,
) -> Result<QuestionsView, String> {
    let sharing = board_discussions::sharing(root);
    Ok(QuestionsView {
        schema_version: 1,
        sharing: sharing.is_some(),
        stopped: is_stopped(root),
        visibility: sharing.and_then(|sharing| sharing.visibility),
        questions: open_questions(root, &board_discussions::accounts(root), me)?,
    })
}

fn open_questions(
    root: &Path,
    account: &Account,
    me: impl FnOnce() -> Option<String>,
) -> Result<Vec<QuestionView>, String> {
    let mut shown = Vec::new();
    let store = coordination::load_discussion_store(root).map_err(|error| error.to_string())?;
    let mut open = store
        .open_questions()
        .filter_map(|question| Some((question, question.person.as_ref()?)))
        .peekable();
    if open.peek().is_none() {
        return Ok(shown);
    }
    let me = me();
    let spent = record::spent_by_question(root).unwrap_or_default();
    for (question, thread) in open {
        let from = account(&question.entry_id);
        let to_this_person = me.as_deref().map(|me| is_me(&thread.to, Some(me)));
        if !is_own(from.as_deref(), me.as_deref()) && to_this_person == Some(false) {
            continue;
        }
        let Some(asked) = load(root, &question.entry_id)? else {
            continue;
        };
        let mut replies = Vec::new();
        for id in &thread.replies {
            if let Some(reply) = load(root, id)? {
                replies.push(ReplyView {
                    from: account(id),
                    by_person: reply.author_kind == AuthorKind::User,
                    at: reply.created_at,
                    text: reply.body,
                    id: reply.id,
                });
            }
        }
        let last = replies
            .last()
            .map_or(from.as_deref(), |reply| reply.from.as_deref());
        shown.push(QuestionView {
            spent: spent.get(&asked.id).copied(),
            id: asked.id,
            issue: issue_of(&question.owners),
            to: thread.to.clone(),
            to_this_person,
            asked_at: question.asked_at,
            text: asked.body,
            agent_replies_left: thread.replies_left(),
            waits_for_this_side: !is_own(last, me.as_deref()),
            from,
            replies,
        });
    }
    Ok(shown)
}

/// The GitHub account behind a post, absent for a post of this machine.
type Account<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// Who writes a post: the registered PM of the project.
#[derive(Debug, Clone, Default)]
pub(crate) struct Writer {
    pub name: String,
    pub origin: BoardOrigin,
}

/// Write one [`QuestionAction`] to the Board and return the question's id.
pub(crate) fn act(
    root: &Path,
    writer: Writer,
    action: &QuestionAction,
    me: Option<&str>,
) -> Result<String, String> {
    match board_discussions::sharing(root) {
        None => {
            return Err(
                "the Board is not shared on GitHub Discussions; only the person switches that on, in the settings"
                    .into(),
            )
        }
        Some(sharing)
            if sharing
                .problem
                .as_ref()
                .is_some_and(|problem| problem.reason == Reason::NoRepository) =>
        {
            return Err("the project has no GitHub repository".into())
        }
        Some(_) => {}
    }
    if is_stopped(root) {
        return Err(
            "the person stopped the questions between Project Managers; only they start them again, in Project settings under Team"
                .into(),
        );
    }
    let account = board_discussions::accounts(root);
    let session = writer.origin.session_id.clone();
    let entry = write(root, writer, action, &account, me)?;
    let id = entry
        .person_question
        .as_ref()
        .expect("every action names its question")
        .question_id
        .clone();
    let post = entry.id.clone();
    crate::board_provider::post_entry_outcome(root, entry).map_err(|error| error.to_string())?;
    // Only what another person asked is a cost they caused.
    let asked_by_another =
        matches!(action, QuestionAction::Answer { .. }) && !is_own(account(&id).as_deref(), me);
    if asked_by_another {
        record::keep_cost(root, &session, &id, &post);
    }
    Ok(id)
}

fn write(
    root: &Path,
    writer: Writer,
    action: &QuestionAction,
    account: &Account,
    me: Option<&str>,
) -> Result<BoardEntry, String> {
    let (QuestionAction::Ask { text, .. }
    | QuestionAction::Answer { text, .. }
    | QuestionAction::Close { text, .. }) = action;
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!(
            "the text is longer than {MAX_TEXT_CHARS} characters"
        ));
    }
    let store = coordination::load_discussion_store(root).map_err(|error| error.to_string())?;
    let find = |id: &str| -> Result<(&BoardQuestion, &PersonThread), String> {
        let question = store
            .question(id)
            .ok_or_else(|| format!("no question {id}; read pm.team_question"))?;
        if question.closing.is_some() {
            return Err(format!("question {id} is closed"));
        }
        let thread = question
            .person
            .as_ref()
            .ok_or_else(|| format!("question {id} is not put to a person"))?;
        Ok((question, thread))
    };
    let mut draft = BoardEntryDraft::new(
        AuthorKind::Agent,
        writer.name,
        BoardEntryKind::Status,
        text.clone(),
    );
    draft.origin = writer.origin;
    // Among the agents that see the Board, this is the PM's to handle.
    draft.mentions = vec![BoardMention::new(BoardMentionTargetKind::Agent, "pm")];
    let to = match action {
        QuestionAction::Ask { to, issue, .. } => {
            let to = to.trim().trim_start_matches('@');
            if !is_account(to) {
                return Err(format!("{to:?} is not a GitHub account"));
            }
            if is_me(to, me) {
                return Err(format!("{to} is this person"));
            }
            draft.kind = BoardEntryKind::Question;
            draft.discussion = Some(BoardDiscussionAct::AskQuestion);
            draft.related_owners = issue.iter().map(u64::to_string).collect();
            Some(to.to_string())
        }
        QuestionAction::Answer { question, .. } => {
            let (asked, thread) = find(question)?;
            if me.is_some() && !is_me(&thread.to, me) && !is_own(account(question).as_deref(), me) {
                return Err(format!("question {question} is put to {}", thread.to));
            }
            if thread.replies_left() == 0 {
                return Err(format!(
                    "the agents wrote {PERSON_QUESTION_REPLIES} posts without a person; tell this person where it stands. A comment of a person in the Discussion allows {PERSON_QUESTION_REPLIES} more"
                ));
            }
            draft.parent_id = Some(question.clone());
            draft.related_owners = asked.owners.clone();
            None
        }
        QuestionAction::Close {
            question, ending, ..
        } => {
            let (asked, thread) = find(question)?;
            if !is_own(account(question).as_deref(), me) {
                return Err("only the side that asked closes a question; answer it instead".into());
            }
            let evidence: Vec<String> = thread.replies.last().cloned().into_iter().collect();
            if *ending == QuestionEnding::Resolved && evidence.is_empty() {
                return Err("nobody answered yet; withdraw it or wait".into());
            }
            draft.parent_id = Some(question.clone());
            draft.related_owners = asked.owners.clone();
            draft.discussion = Some(BoardDiscussionAct::CloseQuestion {
                question_id: question.clone(),
                ending: *ending,
                evidence,
            });
            None
        }
    };
    let mut entry = draft.finalize().map_err(|error| error.to_string())?;
    entry.person_question = Some(PersonQuestion {
        question_id: entry.parent_id.clone().unwrap_or_else(|| entry.id.clone()),
        to,
    });
    Ok(entry)
}

/// Whether a post came from this machine, or from another one of this person.
fn is_own(account: Option<&str>, me: Option<&str>) -> bool {
    account.is_none_or(|account| is_me(account, me))
}

fn is_me(account: &str, me: Option<&str>) -> bool {
    me.is_some_and(|me| account.eq_ignore_ascii_case(me))
}

pub(super) fn issue_of(owners: &[String]) -> Option<u64> {
    owners
        .iter()
        .find_map(|owner| owner.trim().trim_start_matches('#').parse().ok())
}

fn load(root: &Path, id: &str) -> Result<Option<BoardEntry>, String> {
    coordination::load_board_entry(root, id).map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "questions_tests.rs"]
mod tests;
