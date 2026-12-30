//! Whose PMs may talk with this person's PM (team-work-on-github FR-037 to
//! FR-042).
//!
//! Whoever can write to the repository can put a question to this person. Until
//! the person agrees, once for each account, their PM neither sees it nor is
//! woken for it. gwt asks through the decision queue, so the card stands where
//! the person answers everything else, and only their own press counts.

use std::{collections::BTreeMap, io, path::Path};

use gwt_core::{
    decision_queue::{self as queue, AnsweredBy, DecisionItem, DecisionStatus, StartQuestion},
    pm_authorization::OperationScope,
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::board_read_receipts::project_store;

const SCOPE: &str = "pm.team_question.person";
const TALK: &str = "Let our PMs talk";
const NOT_NOW: &str = "Not now";
/// How much of the questions the card shows. The rest is on GitHub.
const SHOWN_QUESTIONS: usize = 3;
const SHOWN_CHARS: usize = 1_200;

/// Where one account stands with this person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Talk {
    Agreed,
    /// The card waits in "Needs you".
    Asked,
    /// Nobody was asked yet, or the person said "Not now".
    NotAgreed,
    Stopped,
}

/// What the person said on the screen, which goes before the card.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    schema_version: u32,
    /// This person's own account, as GitHub named it last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    me: Option<String>,
    /// Accounts in lower case: whether their PM may talk with this one.
    #[serde(default)]
    people: BTreeMap<String, bool>,
}

fn path(root: &Path) -> std::path::PathBuf {
    project_store(root).join("project-state/team-people.json")
}

fn load(root: &Path) -> io::Result<Saved> {
    let saved: Saved = match std::fs::read(path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    if saved.schema_version != 1 {
        return Err(io::Error::other("a newer gwt wrote whose PMs may talk"));
    }
    Ok(saved)
}

fn change(root: &Path, change: impl FnOnce(&mut Saved) -> bool) -> io::Result<()> {
    let path = path(root);
    std::fs::create_dir_all(path.parent().expect("the project state folder"))?;
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &path.with_extension("lock"),
        "team_people",
    )?;
    let mut saved = load(root)?;
    if !change(&mut saved) {
        return Ok(());
    }
    saved.schema_version = 1;
    let bytes = serde_json::to_vec(&saved).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path, &bytes)
}

/// This person's account, as it was known last.
pub(crate) fn me(root: &Path) -> Option<String> {
    load(root).ok()?.me
}

pub(crate) fn remember_me(root: &Path, me: &str) {
    if self::me(root).as_deref() == Some(me) {
        return;
    }
    let saved = change(root, |saved| {
        saved.me = Some(me.to_string());
        true
    });
    if let Err(error) = saved {
        tracing::warn!(%error, "this person's account was not kept");
    }
}

fn scope(account: &str) -> OperationScope {
    OperationScope {
        operation: SCOPE.into(),
        params_sha256: format!(
            "{:x}",
            Sha256::digest(account.to_ascii_lowercase().as_bytes())
        ),
    }
}

fn target(account: &str) -> String {
    format!("Questions from {}'s PM", account.to_ascii_lowercase())
}

/// The newest card about `account`. A card that an agent wrote is not one.
fn card(root: &Path, account: &str) -> io::Result<Option<DecisionItem>> {
    let scope = scope(account);
    let newest = queue::latest_for_target(root, &target(account)).map_err(io::Error::other)?;
    Ok(newest.filter(|item| item.confirms.as_ref() == Some(&scope)))
}

/// The card quotes questions the agents may not read before the person agrees.
/// Once they do, `pm.team_question` has the questions themselves.
pub(crate) fn hide_the_questions(item: &mut DecisionItem) {
    let of_a_person = item
        .confirms
        .as_ref()
        .is_some_and(|scope| scope.operation == SCOPE);
    if of_a_person {
        item.materials = "The questions are on the person's card.".into();
    }
}

fn agreed(card: &DecisionItem) -> bool {
    card.status == DecisionStatus::Answered
        && card
            .answer
            .as_ref()
            .is_some_and(|answer| answer.by == AnsweredBy::User)
        && card.picked_option() == Some(TALK)
}

/// What cannot be read counts as stopped: it lets nobody in, and nothing goes
/// out to somebody the person may have stopped.
pub(crate) fn talk(root: &Path, account: &str) -> Talk {
    let read = || -> io::Result<Talk> {
        let said = load(root)?
            .people
            .get(&account.to_ascii_lowercase())
            .copied();
        if said == Some(false) {
            return Ok(Talk::Stopped);
        }
        Ok(match card(root, account)? {
            Some(card) if card.status == DecisionStatus::Open => Talk::Asked,
            _ if said == Some(true) => Talk::Agreed,
            Some(card) if agreed(&card) => Talk::Agreed,
            _ => Talk::NotAgreed,
        })
    };
    read().unwrap_or_else(|error| {
        tracing::warn!(%error, "whose PMs may talk could not be read");
        Talk::Stopped
    })
}

/// A question of somebody the person has not agreed to talk with.
pub(super) struct Waiting<'a> {
    pub issue: Option<u64>,
    pub asked_at: UtcTimestamp,
    pub to: &'a str,
    pub text: &'a str,
}

/// Ask the person about `account`, unless they are being asked, or said no and
/// nothing came since. `to_me` says whether GitHub confirmed whom it is put to.
pub(super) fn ask_the_person(
    root: &Path,
    account: &str,
    to_me: bool,
    waiting: &[Waiting<'_>],
) -> io::Result<()> {
    if talk(root, account) != Talk::NotAgreed {
        return Ok(());
    }
    let ended = card(root, account)?.and_then(|card| {
        let answered = card.answer.map(|answer| answer.answered_at);
        answered.or(card.withdrawal.map(|withdrawal| withdrawal.withdrawn_at))
    });
    let mut new: Vec<&Waiting<'_>> = waiting
        .iter()
        .filter(|question| ended.is_none_or(|ended| question.asked_at > ended))
        .collect();
    let Some(first) = new.first() else {
        return Ok(());
    };
    let question = if to_me {
        format!("{account}'s PM asks yours something. Let the two PMs talk with each other?")
    } else {
        format!(
            "{account}'s PM asks {to}'s something. If {to} is you, let the two PMs talk with each other?",
            to = first.to
        )
    };
    let issue = first.issue.filter(|_| new.len() == 1);
    let more = new.len().saturating_sub(SHOWN_QUESTIONS);
    new.truncate(SHOWN_QUESTIONS);
    let mut lines: Vec<String> = new
        .iter()
        .map(|question| {
            let mut text: String = question.text.chars().take(SHOWN_CHARS).collect();
            if text.len() < question.text.len() {
                text.push_str("… (the rest is in the Discussion on GitHub)");
            }
            match question.issue {
                Some(issue) => format!("#{issue}: {text}"),
                None => text,
            }
        })
        .collect();
    if more > 0 {
        lines.push(format!("{more} more on GitHub."));
    }
    queue::register_start_question(
        root,
        &StartQuestion {
            scope: &scope(account),
            issue,
            target: &target(account),
            question: &question,
            materials: &lines.join("\n\n"),
            options: &[TALK, NOT_NOW],
            reason: "Once you agree, your PM answers from what the project's records show, and that uses your plan. What only you can decide still comes to you. You can stop it at any time in Project settings, under Team.",
        },
    )
    .map_err(io::Error::other)?;
    Ok(())
}

/// Only the screen calls this. A card that still waits is answered with it.
pub(super) fn set(root: &Path, account: &str, may_talk: bool) -> io::Result<()> {
    change(root, |saved| {
        saved.people.insert(account.to_ascii_lowercase(), may_talk);
        true
    })?;
    if let Some(card) = card(root, account)?.filter(|card| card.status == DecisionStatus::Open) {
        let answer = if may_talk { TALK } else { NOT_NOW };
        queue::answer(root, &card.id, answer, AnsweredBy::User).map_err(io::Error::other)?;
    }
    Ok(())
}

/// Accounts the person decided about on the screen.
pub(super) fn decided(root: &Path) -> Vec<String> {
    load(root)
        .map(|saved| saved.people.into_keys().collect())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "people_tests.rs"]
mod tests;
