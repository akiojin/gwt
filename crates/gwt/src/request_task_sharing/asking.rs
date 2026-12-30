//! What waits for the person's press before it goes to another person's PM
//! (team-work-on-github FR-043 to FR-045).
//!
//! The first question to somebody, and in a public repository every post, is
//! shown to the person word for word. gwt keeps the finished post beside the
//! Board, so nothing of it is there or on GitHub before the press, and sends
//! it itself after one.

use std::{io, path::Path};

use gwt_core::{
    coordination::{self, BoardDiscussionAct, BoardEntry},
    decision_queue::{self as queue, AnsweredBy, DecisionItem, DecisionStatus, StartQuestion},
    pm_authorization::OperationScope,
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    people::{self, Talk},
    questions,
    record::{self, Act, Role},
};
use crate::board_read_receipts::project_store;

const SCOPE: &str = "pm.team_question.send";
const DO_NOT_SEND: &str = "Don't send";

/// One finished post. The card that asks about it names it by [`scope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Waiting {
    to: String,
    entry: BoardEntry,
}

/// A post that has not been sent, as the PM and the screen see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsent {
    pub question: String,
    pub to: String,
    pub issue: Option<u64>,
    pub text: String,
}

fn path(root: &Path) -> std::path::PathBuf {
    project_store(root).join("project-state/team-unsent.json")
}

fn load(root: &Path) -> io::Result<Vec<Waiting>> {
    match std::fs::read(path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn save(root: &Path, waiting: &[Waiting]) -> io::Result<()> {
    if waiting.is_empty() {
        return match std::fs::remove_file(path(root)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let bytes = serde_json::to_vec(waiting).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path(root), &bytes)
}

fn lock(root: &Path) -> io::Result<gwt_core::operation_deadline::NamedFileLock> {
    let path = path(root);
    std::fs::create_dir_all(path.parent().expect("the project state folder"))?;
    gwt_core::operation_deadline::NamedFileLock::acquire(
        &path.with_extension("lock"),
        "team_unsent",
    )
}

fn question_of(entry: &BoardEntry) -> &str {
    entry
        .person_question
        .as_ref()
        .map_or(entry.id.as_str(), |part| part.question_id.as_str())
}

fn asks(entry: &BoardEntry) -> bool {
    entry.discussion == Some(BoardDiscussionAct::AskQuestion)
}

fn scope(entry: &BoardEntry) -> OperationScope {
    OperationScope {
        operation: SCOPE.into(),
        params_sha256: format!("{:x}", Sha256::digest(entry.id.as_bytes())),
    }
}

/// Whether a post to `to` is shown to the person first. A repository that did
/// not say who can read it counts as public.
pub(super) fn needs_a_press(asking: bool, talk: Talk, visibility: Option<&str>) -> bool {
    !matches!(visibility, Some("PRIVATE" | "INTERNAL")) || (asking && talk != Talk::Agreed)
}

/// How many questions to `to`, and to anybody, wait for a press.
pub(super) fn waiting_questions(root: &Path, to: &str) -> io::Result<(usize, usize)> {
    let waiting = load(root)?;
    let asked = waiting.iter().filter(|one| asks(&one.entry));
    let of_them = asked.clone().filter(|one| one.to.eq_ignore_ascii_case(to));
    Ok((of_them.count(), asked.count()))
}

/// Keep `entry` and show it to the person.
pub(super) fn show(
    root: &Path,
    entry: BoardEntry,
    to: &str,
    visibility: Option<&str>,
) -> Result<(), String> {
    let failed = |error: io::Error| error.to_string();
    let _lock = lock(root).map_err(failed)?;
    let mut waiting = load(root).map_err(failed)?;
    let same = |one: &&Waiting| {
        if asks(&entry) {
            asks(&one.entry) && one.to.eq_ignore_ascii_case(to) && one.entry.body == entry.body
        } else {
            question_of(&one.entry) == question_of(&entry)
        }
    };
    if waiting.iter().any(|one| same(&one)) {
        return Err(
            "a post like this already waits for the person in \"Needs you\"; gwt sends it when they press"
                .into(),
        );
    }
    let issue = questions::issue_of(&entry.related_owners);
    let text = gwt_core::feedback::mask_shared_text(&entry.body, root);
    let (question, send) = if asks(&entry) {
        (format!("Ask {to}'s PM this?"), "Ask")
    } else if entry.discussion.is_some() {
        (
            format!("Tell {to}'s PM this and close the question?"),
            "Send",
        )
    } else {
        (format!("Send this answer to {to}'s PM?"), "Send")
    };
    let mut reasons = Vec::new();
    if asks(&entry) && people::talk(root, to) != Talk::Agreed {
        reasons.push(format!(
            "With this you also agree that the two PMs talk: {to}'s PM can answer and ask yours, and what yours answers uses your plan. You can stop it at any time in Project settings, under Team."
        ));
    }
    reasons.push(match visibility {
        Some("PRIVATE" | "INTERNAL") => {
            "It is written in the repository's Discussions, for everybody who can read the repository.".to_string()
        }
        _ => "It is written in the repository's Discussions, where everybody can read it. In a public repository gwt shows you each post before it goes.".to_string(),
    });
    // A card without its post would do nothing when it is pressed. A post
    // without its card is dropped on the next look.
    waiting.push(Waiting {
        to: to.to_string(),
        entry: entry.clone(),
    });
    save(root, &waiting).map_err(failed)?;
    let card = queue::register_start_question(
        root,
        &StartQuestion {
            scope: &scope(&entry),
            issue,
            target: &format!("Post {} to {to}'s PM", entry.id),
            question: &question,
            materials: &text,
            options: &[send, DO_NOT_SEND],
            reason: &reasons.join(" "),
        },
    );
    if card.is_err() {
        waiting.pop();
        save(root, &waiting).map_err(failed)?;
    }
    card.map(drop).map_err(|error| error.to_string())
}

/// What still waits, oldest first.
pub(super) fn unsent(root: &Path) -> io::Result<Vec<Unsent>> {
    Ok(load(root)?
        .into_iter()
        .map(|one| Unsent {
            question: question_of(&one.entry).to_string(),
            issue: questions::issue_of(&one.entry.related_owners),
            text: one.entry.body,
            to: one.to,
        })
        .collect())
}

enum Press {
    Waits,
    Send,
    Drop,
}

/// Only this person's own press on the card gwt wrote for this very post.
fn press(cards: &[DecisionItem], one: &Waiting) -> Press {
    let scope = scope(&one.entry);
    let card = cards
        .iter()
        .find(|card| card.confirms.as_ref() == Some(&scope));
    match card {
        Some(card) if card.status == DecisionStatus::Open => Press::Waits,
        Some(card)
            if card.status == DecisionStatus::Answered
                && card
                    .answer
                    .as_ref()
                    .is_some_and(|it| it.by == AnsweredBy::User)
                && card.picked_option().is_some()
                && card.picked_option() == card.options.first().map(String::as_str) =>
        {
            Press::Send
        }
        _ => Press::Drop,
    }
}

/// Send what the person said yes to, and forget what they said no to. Runs
/// after each answer, and on a tick for a yes that gwt was closed after.
pub fn send_agreed(root: &Path) -> io::Result<()> {
    // While the Board is not shared it would stay on this one, where nobody it
    // is for reads it.
    if !path(root).exists()
        || questions::is_stopped(root)
        || crate::board_discussions::sharing(root).is_none()
    {
        return Ok(());
    }
    let _lock = lock(root)?;
    let mut waiting = load(root)?;
    let cards = queue::list(root, None, true).map_err(io::Error::other)?;
    let mut index = 0;
    while let Some(one) = waiting.get(index) {
        match press(&cards, one) {
            Press::Waits => {
                index += 1;
                continue;
            }
            Press::Send => {
                if let Err(reason) = send(root, one)? {
                    tracing::warn!(%reason, "a post the person agreed to was not sent");
                    record::add(
                        root,
                        &record::Entry {
                            with: Some(one.to.clone()),
                            issue: questions::issue_of(&one.entry.related_owners),
                            ..record::Entry::here(Act::NotSent, Role::Pm)
                        },
                    );
                }
            }
            Press::Drop => {}
        }
        waiting.remove(index);
        // What is sent is not sent again, whatever becomes of the rest.
        save(root, &waiting)?;
    }
    Ok(())
}

/// The inner error says why it does not go any more.
fn send(root: &Path, one: &Waiting) -> io::Result<Result<(), String>> {
    // It was sent, and gwt ended before it could forget it.
    let there = coordination::load_board_entry(root, &one.entry.id).map_err(io::Error::other)?;
    if there.is_some() {
        return Ok(Ok(()));
    }
    let agreed = people::talk(root, &one.to);
    if agreed == Talk::Stopped {
        return Ok(Err(format!("the questions with {} are stopped", one.to)));
    }
    if !asks(&one.entry) {
        let store = coordination::load_discussion_store(root).map_err(io::Error::other)?;
        let open = store
            .question(question_of(&one.entry))
            .is_some_and(|question| question.closing.is_none());
        if !open {
            return Ok(Err("the question was closed in the meantime".into()));
        }
    } else if agreed != Talk::Agreed {
        people::set(root, &one.to, true)?;
    }
    let now = UtcTimestamp::now();
    let entry = BoardEntry {
        created_at: now,
        updated_at: now,
        ..one.entry.clone()
    };
    crate::board_provider::post_entry_outcome(root, entry).map_err(io::Error::other)?;
    Ok(Ok(()))
}

#[cfg(test)]
#[path = "asking_tests.rs"]
mod tests;
