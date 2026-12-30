//! How two computers get to know each other: through a post under the person's
//! own GitHub account, and a card for the person on the other side.

use std::{io, path::Path};

use gwt_core::{
    coordination::{
        self, AuthorKind, BoardEntry, BoardEntryDraft, BoardEntryKind, BoardQuestion, Introduction,
        PersonQuestion,
    },
    decision_queue::{self as queue, AnsweredBy, DecisionItem, DecisionStatus, StartQuestion},
    pm_authorization::OperationScope,
    timestamp::UtcTimestamp,
};
use sha2::{Digest, Sha256};

use super::{
    agreement::{self, number, Computer},
    seal::ComputerId,
    store,
};
use crate::{
    board_discussions,
    request_task_sharing::{
        people::{self, Talk},
        questions,
    },
};

const SCOPE: &str = "pm.direct_talk.computer";
const TALK_DIRECTLY: &str = "Talk directly";
const NOT_NOW: &str = "Not now";

/// What the person of this computer is called, and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Here {
    pub account: String,
    /// GitHub's id of the repository.
    pub repository: String,
}

/// `None` until GitHub said both, and while gwt writes there as its App: an
/// introduction counts only under the account of a person.
pub fn here(root: &Path) -> Option<Here> {
    if crate::github_apps::identity::writer_for(root, true) != Ok(None) {
        return None;
    }
    Some(Here {
        account: people::me(root)?,
        repository: board_discussions::repository_id(root)?,
    })
}

fn scope(account: &str, computer: &ComputerId) -> OperationScope {
    let what = format!(
        "{}\0{}",
        account.to_ascii_lowercase(),
        computer.fingerprint()
    );
    OperationScope {
        operation: SCOPE.into(),
        params_sha256: format!("{:x}", Sha256::digest(what.as_bytes())),
    }
}

/// Do what the person said on the cards about new computers, and ask about
/// those that they were not asked about. Each is asked about once, and one of
/// each person at a time. After a "Not now" it stays in Project settings,
/// under Team.
pub fn settle(root: &Path) -> io::Result<()> {
    if questions::is_stopped(root) {
        return Ok(());
    }
    let mut cards = None;
    for (account, person) in agreement::everybody(root)? {
        if person.new.is_empty() || people::talk(root, &account) != Talk::Agreed {
            continue;
        }
        let cards = match &cards {
            Some(cards) => cards,
            None => cards.insert(queue::list(root, None, true).map_err(io::Error::other)?),
        };
        let card_of = |computer: &Computer| {
            let scope = scope(&account, &computer.id);
            cards
                .iter()
                .rfind(|card| card.confirms.as_ref() == Some(&scope))
        };
        let mut waits = person
            .new
            .iter()
            .any(|new| card_of(new).is_some_and(|card| card.status == DecisionStatus::Open));
        for computer in &person.new {
            match card_of(computer) {
                Some(card) => {
                    if let Some(said_at) = yes(card).filter(|at| *at > computer.used_at) {
                        let now = UtcTimestamp::now();
                        agreement::agree(root, &account, &computer.id, said_at, now)?;
                    }
                }
                None if waits => {}
                None => {
                    waits = true;
                    let first = person.computers.is_empty() && person.gone.is_empty();
                    // Those the person ended are offered, too.
                    let another = !first || person.new.len() > 1;
                    ask(root, &account, computer, another)?;
                }
            }
        }
    }
    Ok(())
}

/// When this person's own press said so. Nobody else can agree.
fn yes(card: &DecisionItem) -> Option<UtcTimestamp> {
    let answer = card.answer.as_ref()?;
    (card.status == DecisionStatus::Answered
        && card.picked_option() == Some(TALK_DIRECTLY)
        && answer.by == AnsweredBy::User)
        .then_some(answer.answered_at)
}

fn ask(root: &Path, account: &str, computer: &Computer, another: bool) -> io::Result<()> {
    let number = number(&computer.id);
    let (question, warning) = if another {
        (
            format!("Is this new computer {account}'s? Let the two PMs talk directly with it?"),
            format!("\n\ngwt knows another computer of {account} already. If you do not know of a new one, ask {account} for this number in person or by phone before you agree."),
        )
    } else {
        (
            format!("{account} wants the two PMs to talk directly, without GitHub in between. Do you, too?"),
            String::new(),
        )
    };
    queue::register_start_question(
        root,
        &StartQuestion {
            scope: &scope(account, &computer.id),
            issue: None,
            // One for each person: a new card takes the place of one about a
            // computer that is not offered any more.
            target: &format!("Direct talk with {account}"),
            question: &question,
            materials: &format!(
                "{account}'s computer: {name}, number {number}. {account} sees the same number.{warning}",
                name = computer.name
            ),
            options: &[TALK_DIRECTLY, NOT_NOW],
            reason: &format!("Their questions and answers then go from computer to computer, and nothing of them is on GitHub. {account}'s computer sees the addresses of yours, on the internet and in your home or office network, and yours sees theirs. gwt writes the key of this computer into your question on GitHub, for {account}'s gwt to read. You can end it at any time in Project settings, under Team."),
        },
    )
    .map_err(io::Error::other)?;
    Ok(())
}

/// Tell everybody the person wants to be connected with the key of this
/// computer, once for each key. Whoever shares no question with this person
/// is told with the first one.
pub fn tell(root: &Path, here: &Here, key: &ComputerId) -> io::Result<()> {
    if questions::is_stopped(root) {
        return Ok(());
    }
    for (account, person) in agreement::everybody(root)? {
        if !person.wanted
            || person.told == Some(*key)
            || people::talk(root, &account) != Talk::Agreed
        {
            continue;
        }
        let Some(question) = question_with(root, &here.account, Some(&account))? else {
            continue;
        };
        let text = format!(
            "The PMs of {} and {account} can talk directly with this computer once both agreed. Its number is {}.",
            here.account,
            number(key)
        );
        introduce(root, here, &question, *key, false, text)?;
        agreement::told(root, &account, *key)?;
    }
    Ok(())
}

/// Tell everybody that `computer` is not this person's any more. It cannot be
/// undone.
pub fn take_back_own(root: &Path, here: &Here, computer: &ComputerId) -> io::Result<()> {
    let question = question_with(root, &here.account, None)?
        .ok_or_else(|| io::Error::other("there is no question on GitHub to write it to"))?;
    let text = format!(
        "{} took back the computer with the number {}. No gwt talks with it any more.",
        here.account,
        number(computer)
    );
    introduce(root, here, &question, *computer, true, text)?;
    agreement::own_is_gone(root, computer)
}

/// The latest question on GitHub between this person and `other`, or anybody.
/// An open one comes first.
fn question_with(root: &Path, me: &str, other: Option<&str>) -> io::Result<Option<BoardQuestion>> {
    let store = coordination::load_discussion_store(root).map_err(io::Error::other)?;
    let account = board_discussions::accounts(root);
    let direct = store::whose(root)?;
    let same = |one: &str, two: &str| one.eq_ignore_ascii_case(two);
    let between = |question: &BoardQuestion| {
        let Some(thread) = &question.person else {
            return false;
        };
        let from = account(&question.entry_id).filter(|from| !same(from, me));
        match (from, other) {
            (None, Some(other)) => same(&thread.to, other),
            (Some(from), Some(other)) => same(&from, other) && same(&thread.to, me),
            (None, None) => true,
            (Some(_), None) => same(&thread.to, me),
        }
    };
    Ok(store
        .person_questions()
        .filter(|question| direct(&question.entry_id).is_none() && between(question))
        .max_by_key(|question| (question.closing.is_none(), question.asked_at))
        .cloned())
}

fn introduce(
    root: &Path,
    here: &Here,
    question: &BoardQuestion,
    computer: ComputerId,
    gone: bool,
    text: String,
) -> io::Result<()> {
    let mut draft = BoardEntryDraft::new(AuthorKind::System, "gwt", BoardEntryKind::Status, text);
    draft.parent_id = Some(question.entry_id.clone());
    draft.related_owners = question.owners.clone();
    let entry = draft.finalize().map_err(io::Error::other)?;
    let entry = BoardEntry {
        person_question: Some(PersonQuestion {
            question_id: question.entry_id.clone(),
            to: None,
            introduces: Some(Introduction {
                version: Introduction::VERSION,
                repository: here.repository.clone(),
                account: here.account.clone(),
                computer: computer.into(),
                // Everybody who can read the repository can read this, and
                // the real name of a computer says more than they need.
                name: agreement::KINDS[kind_of_computer()].into(),
                gone,
            }),
        }),
        ..entry
    };
    // Whoever reads "it was told" or "it was taken back" here relies on it.
    // Queued once: to queue it again after it went out would send it twice.
    board_discussions::queue(root, &entry)?;
    coordination::import_remote_entries(root, vec![entry]).map_err(io::Error::other)?;
    Ok(())
}

/// Its place in [`agreement::KINDS`].
fn kind_of_computer() -> usize {
    match std::env::consts::OS {
        "macos" => 0,
        "windows" => 1,
        _ => 2,
    }
}

#[cfg(test)]
#[path = "introductions_tests.rs"]
mod tests;
