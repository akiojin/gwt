//! With which computers of which people this one may be connected.
//!
//! Only the person's press on the screen of this computer puts anybody here.
//! It is read again for every word that comes or goes, so a stop from another
//! window counts at once, and what cannot be read counts as a no.

use std::{collections::BTreeMap, io, path::Path};

use gwt_core::{coordination::Introduction, timestamp::UtcTimestamp};
use gwt_github::issue_auto_claim::is_account;
use serde::{Deserialize, Serialize};

use super::{
    seal::ComputerId,
    store::{self, Other},
};
use crate::{
    board_read_receipts::project_store,
    request_task_sharing::{
        people::{self, Talk},
        questions,
    },
};

const VERSION: u32 = 1;
const MOST_PEOPLE: usize = 8;
const MOST_COMPUTERS: usize = 4;
/// What a computer is called on the cards. Anything else that somebody writes
/// there would be their words in the mouth of gwt.
pub const KINDS: [&str; 3] = ["a Mac", "a Windows PC", "a Linux computer"];
const UNKNOWN_KIND: &str = "a computer";
/// A computer that was not there for so long is asked about again.
const UNUSED_DAYS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Computer {
    pub id: ComputerId,
    pub name: String,
    /// The comment that introduced it. When that is gone, so is the computer.
    pub comment: String,
    /// When it was connected last, or came to the list it is in.
    pub used_at: UtcTimestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    /// This person wants to be connected with them.
    pub wanted: bool,
    pub computers: Vec<Computer>,
    /// Introduced, and the person did not agree to them so far.
    pub new: Vec<Computer>,
    /// The key of this computer that they were told.
    pub told: Option<ComputerId>,
    /// Keys that were taken back. They never count again.
    pub gone: Vec<ComputerId>,
    /// A computer they were connected with was taken back since the person
    /// began, and no other one came in its place.
    #[serde(default)]
    pub lost: bool,
}

impl Person {
    fn end(&mut self, now: UtcTimestamp) {
        self.wanted = false;
        self.told = None;
        self.lost = false;
        // Offered anew, so that no yes from before counts.
        self.new.iter_mut().for_each(|new| new.used_at = now);
        for computer in std::mem::take(&mut self.computers) {
            self.offer(Computer {
                used_at: now,
                ..computer
            });
        }
    }

    /// Let the person decide about `computer`. Only the newest ones stay,
    /// however many somebody writes.
    fn offer(&mut self, computer: Computer) {
        self.new.push(computer);
        let more = self.new.len().saturating_sub(MOST_COMPUTERS);
        self.new.drain(..more);
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    /// By account, in lower case.
    people: BTreeMap<String, Person>,
    /// Computers of this person, this one among them, that others were told.
    #[serde(default)]
    own: Vec<Computer>,
    /// The key of this very computer.
    #[serde(default)]
    this: Option<ComputerId>,
    /// Those that this person took back.
    #[serde(default)]
    own_gone: Vec<ComputerId>,
}

impl Saved {
    fn lose_own(&mut self, id: ComputerId) {
        self.own.retain(|own| own.id != id);
        if !self.own_gone.contains(&id) {
            self.own_gone.push(id);
        }
    }

    fn person(&mut self, account: &str) -> &mut Person {
        self.people.entry(account.to_ascii_lowercase()).or_default()
    }
}

/// Why nothing may come from or go to a computer.
#[derive(Debug, thiserror::Error)]
pub enum No {
    #[error("the person stopped the questions with this account")]
    Stopped,
    #[error("the person did not agree to a direct connection")]
    NotAgreed,
    #[error("this computer was taken back")]
    Gone,
    #[error("this computer was not there for {UNUSED_DAYS} days")]
    Unused,
    #[error("it is not known who may be connected: {0}")]
    Unknown(#[from] io::Error),
}

/// Twenty digits for two people who want to compare. With fewer, somebody
/// could make a key that has the number of another one.
pub fn number(computer: &ComputerId) -> String {
    let digits = u128::from_str_radix(&computer.fingerprint()[..32], 16).expect("hex digits");
    let digits = format!("{:020}", digits % 10_u128.pow(20));
    [&digits[..5], &digits[5..10], &digits[10..15], &digits[15..]].join(" ")
}

fn path(root: &Path) -> std::path::PathBuf {
    project_store(root).join("project-state/direct-people.json")
}

fn load(root: &Path) -> io::Result<Saved> {
    let saved: Saved = match std::fs::read(path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    if saved.schema_version != VERSION {
        return Err(io::Error::other("a newer gwt wrote who may be connected"));
    }
    Ok(saved)
}

fn change<T>(root: &Path, change: impl FnOnce(&mut Saved) -> io::Result<T>) -> io::Result<T> {
    let path = path(root);
    std::fs::create_dir_all(path.parent().expect("the project state folder"))?;
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &path.with_extension("lock"),
        "direct_people",
    )?;
    let mut saved = load(root)?;
    let result = change(&mut saved)?;
    saved.schema_version = VERSION;
    let bytes = serde_json::to_vec(&saved).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path, &bytes)?;
    Ok(result)
}

pub fn person(root: &Path, account: &str) -> io::Result<Person> {
    let mut saved = load(root)?;
    Ok(saved
        .people
        .remove(&account.to_ascii_lowercase())
        .unwrap_or_default())
}

/// Whether anybody was ever introduced, or wanted, in this project.
pub fn is_known(root: &Path) -> bool {
    path(root).exists()
}

/// Whether the person wants to be connected with anybody.
pub fn is_wanted(root: &Path) -> io::Result<bool> {
    Ok(load(root)?.people.values().any(|person| person.wanted))
}

/// Whether a word may come from `other`, or go there, right now.
pub fn may_talk(root: &Path, other: &Other, now: UtcTimestamp) -> Result<(), No> {
    if questions::is_stopped(root) {
        return Err(No::Stopped);
    }
    match people::talk(root, &other.account) {
        Talk::Agreed => {}
        Talk::Stopped => return Err(No::Stopped),
        Talk::Asked | Talk::NotAgreed => return Err(No::NotAgreed),
    }
    let person = person(root, &other.account)?;
    if person.gone.contains(&other.computer) {
        return Err(No::Gone);
    }
    let known = person.computers.iter();
    let Some(computer) = known
        .filter(|_| person.wanted)
        .find(|computer| computer.id == other.computer)
    else {
        return Err(No::NotAgreed);
    };
    if computer.used_at < now - time::Duration::days(UNUSED_DAYS) {
        return Err(No::Unused);
    }
    Ok(())
}

/// Every computer that may be connected now.
pub fn computers(root: &Path, now: UtcTimestamp) -> io::Result<Vec<Other>> {
    let all = load(root)?
        .people
        .into_iter()
        .flat_map(|(account, person)| {
            person.computers.into_iter().map(move |computer| Other {
                account: account.clone(),
                computer: computer.id,
            })
        });
    Ok(all
        .filter(|other| may_talk(root, other, now).is_ok())
        .collect())
}

/// The one of `account`'s computers that was there last. `None` while there is
/// none yet, and an error once there was one and it does not count any more: a
/// question then waits for the person and does not turn to GitHub by itself.
pub fn computer_of(root: &Path, account: &str, now: UtcTimestamp) -> io::Result<Option<Other>> {
    let person = person(root, account)?;
    let had_one = person.wanted && (person.lost || !person.computers.is_empty());
    let mut computers = person.computers;
    computers.sort_by_key(|computer| std::cmp::Reverse(computer.used_at));
    let found = computers
        .into_iter()
        .map(|computer| Other {
            account: account.into(),
            computer: computer.id,
        })
        .find(|other| may_talk(root, other, now).is_ok());
    if found.is_none() && had_one {
        return Err(io::Error::other(format!(
            "no computer of {account} can be reached directly any more; only the person changes that, in Project settings under Team"
        )));
    }
    Ok(found)
}

fn want(saved: &mut Saved, account: &str) -> io::Result<()> {
    let others = saved.people.iter();
    let connected = others
        .filter(|(name, person)| person.wanted && !name.eq_ignore_ascii_case(account))
        .count();
    if connected >= MOST_PEOPLE {
        return Err(io::Error::other(format!(
            "{MOST_PEOPLE} people are connected directly already"
        )));
    }
    saved.person(account).wanted = true;
    Ok(())
}

/// The person pressed "Talk directly", or took that back. After that each of
/// their computers needs the person's word again.
pub fn set_wanted(root: &Path, account: &str, wanted: bool, now: UtcTimestamp) -> io::Result<()> {
    if wanted && !is_account(account) {
        return Err(io::Error::other(format!(
            "{account:?} is not a GitHub account"
        )));
    }
    if wanted {
        return change(root, |saved| want(saved, account));
    }
    change(root, |saved| {
        saved.person(account).end(now);
        Ok(())
    })?;
    store::drop_waiting(root, account, None)
}

/// As [`set_wanted`], for everybody.
pub fn end_all(root: &Path, now: UtcTimestamp) -> io::Result<()> {
    let accounts: Vec<String> = change(root, |saved| {
        saved.people.values_mut().for_each(|person| person.end(now));
        Ok(saved.people.keys().cloned().collect())
    })?;
    accounts
        .iter()
        .try_for_each(|account| store::drop_waiting(root, account, None))
}

/// `introduction` stood in `comment`, which `author` wrote. The first computer
/// of somebody the person asked for counts at once. Any other one waits for
/// the person's word on its card.
pub fn introduced(
    root: &Path,
    repository: &str,
    author: &str,
    introduction: &Introduction,
    comment: &str,
    now: UtcTimestamp,
) -> io::Result<()> {
    let Ok(id) = ComputerId::try_from(introduction.computer.clone()) else {
        return Ok(());
    };
    // Nobody can say which person an app stands for.
    if introduction.version != Introduction::VERSION
        || introduction.repository != repository
        || author.ends_with("[bot]")
        || !author.eq_ignore_ascii_case(&introduction.account)
    {
        return Ok(());
    }
    let is_own = people::me(root).is_some_and(|me| me.eq_ignore_ascii_case(author));
    if introduction.gone && !is_own {
        return take_back(root, author, &id);
    }
    let computer = Computer {
        id,
        name: KINDS
            .into_iter()
            .find(|kind| *kind == introduction.name)
            .unwrap_or(UNKNOWN_KIND)
            .into(),
        comment: comment.into(),
        used_at: now,
    };
    let known = |computers: &[Computer]| computers.iter().any(|computer| computer.id == id);
    change(root, |saved| {
        // Keys are public, so somebody can say that this one is theirs.
        if !is_own && saved.this == Some(id) {
            return Ok(());
        }
        if is_own {
            if introduction.gone {
                saved.lose_own(id);
            } else if !known(&saved.own) && !saved.own_gone.contains(&id) {
                saved.own.push(computer);
            }
            return Ok(());
        }
        let person = saved.person(author);
        if person.gone.contains(&id) || known(&person.computers) || known(&person.new) {
            return Ok(());
        }
        let first = person.computers.is_empty() && person.new.is_empty() && person.gone.is_empty();
        if person.wanted && first {
            person.lost = false;
            person.computers.push(computer);
        } else {
            person.offer(computer);
        }
        Ok(())
    })
}

/// The person agreed, at `said_at`, to be connected with this very computer.
/// Changes nothing unless it was offered before that.
pub fn agree(
    root: &Path,
    account: &str,
    computer: &ComputerId,
    said_at: UtcTimestamp,
    now: UtcTimestamp,
) -> io::Result<()> {
    change(root, |saved| {
        let mut offered = saved.person(account).new.iter();
        if offered.any(|new| new.id == *computer && said_at <= new.used_at) {
            return Ok(());
        }
        want(saved, account)?;
        let person = saved.person(account);
        // One that was away for too long is only agreed to again.
        let known = person.computers.iter_mut();
        if let Some(known) = known.into_iter().find(|known| known.id == *computer) {
            known.used_at = now;
            return Ok(());
        }
        let Some(at) = person.new.iter().position(|new| new.id == *computer) else {
            return Err(io::Error::other("the computer is not offered any more"));
        };
        if person.computers.len() >= MOST_COMPUTERS {
            return Err(io::Error::other(format!(
                "{MOST_COMPUTERS} computers of {account} are known already"
            )));
        }
        let new = person.new.remove(at);
        person.lost = false;
        person.computers.push(Computer {
            used_at: now,
            ..new
        });
        Ok(())
    })
}

/// They know the key of this computer now.
pub fn told(root: &Path, account: &str, key: ComputerId) -> io::Result<()> {
    change(root, |saved| {
        saved.person(account).told = Some(key);
        Ok(())
    })
}

/// Everybody with whom something is under way.
pub fn everybody(root: &Path) -> io::Result<BTreeMap<String, Person>> {
    Ok(load(root)?.people)
}

/// This computer goes by `key` now.
pub fn this_is(root: &Path, key: ComputerId) -> io::Result<()> {
    if load(root)?.this == Some(key) {
        return Ok(());
    }
    change(root, |saved| {
        saved.this = Some(key);
        for person in saved.people.values_mut() {
            person.computers.retain(|computer| computer.id != key);
            person.new.retain(|computer| computer.id != key);
        }
        Ok(())
    })
}

/// The computers of this person that others were told, and those taken back.
pub fn own(root: &Path) -> io::Result<(Vec<Computer>, Vec<ComputerId>)> {
    let saved = load(root)?;
    Ok((saved.own, saved.own_gone))
}

/// This person took back a computer of their own.
pub fn own_is_gone(root: &Path, computer: &ComputerId) -> io::Result<()> {
    change(root, |saved| {
        saved.lose_own(*computer);
        Ok(())
    })
}

/// The computer is not theirs any more: its owner said so, or its introduction
/// was edited or removed. What waits for it is not sent any more.
pub fn take_back(root: &Path, account: &str, computer: &ComputerId) -> io::Result<()> {
    change(root, |saved| {
        let person = saved.person(account);
        person.lost |= person.computers.iter().any(|known| known.id == *computer);
        person.computers.retain(|known| known.id != *computer);
        person.new.retain(|known| known.id != *computer);
        if !person.gone.contains(computer) {
            person.gone.push(*computer);
        }
        Ok(())
    })?;
    store::drop_waiting(root, account, Some(computer))
}

pub fn used(root: &Path, other: &Other, now: UtcTimestamp) -> io::Result<()> {
    change(root, |saved| {
        let person = saved.people.get_mut(&other.account.to_ascii_lowercase());
        let computers = person.into_iter().flat_map(|person| &mut person.computers);
        for computer in computers.filter(|computer| computer.id == other.computer) {
            computer.used_at = now;
        }
        Ok(())
    })
}

#[cfg(test)]
#[path = "agreement_tests.rs"]
mod tests;
