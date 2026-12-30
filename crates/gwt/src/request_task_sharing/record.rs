//! What this person and the others did with each other's work: hand-overs,
//! questions, changes between the person's own computers, and the switches of
//! Project settings > Team.
//!
//! Questions are on the Board already, with everything said in them, so they
//! are read from there. The rest is one line per act in a file that is only
//! ever added to. The file also keeps what answering another person's question
//! cost, because the Board can be public and the cost stays here.

use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use gwt_core::{
    coordination::{self, AuthorKind, QuestionEnding},
    operation_deadline::NamedFileLock,
    timestamp::UtcTimestamp,
    usage::{
        claude, codex,
        consumption::{parse_claude_events, parse_codex_events},
        UsageProvider,
    },
};
use serde::{Deserialize, Serialize};

use super::team::TeamView;
use crate::board_read_receipts::project_store;

/// How much of the record a screen gets.
const SHOWN: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Offered,
    Withdrawn,
    Declined,
    TakenUp,
    TakenIn,
    Asked,
    Answered,
    Closed,
    ChangeAsked,
    ChangeMade,
    ChangeRefused,
    QuestionsStopped,
    QuestionsResumed,
    AllQuestionsStopped,
    AllQuestionsResumed,
    /// The PMs may talk with one other person's, or may not any more.
    PersonAgreed,
    PersonStopped,
    /// The PMs may talk without GitHub in between, or may not any more.
    DirectAgreed,
    DirectStopped,
    /// A computer of this person is nobody's any more.
    ComputerTakenBack,
    /// What the person agreed to could not go any more.
    NotSent,
    ProgressShown,
    ProgressHidden,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Person,
    /// The PM, on the word of its person.
    #[default]
    Pm,
}

/// Tokens of the person's plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    /// Read for the first time, or written.
    pub new: u64,
    /// Read again from the provider's cache.
    pub cached: u64,
}

impl Spent {
    fn add(&mut self, more: Self) {
        self.new += more.new;
        self.cached += more.cached;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub at: UtcTimestamp,
    pub act: Act,
    /// The GitHub account or the computer that did it. Absent for this side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default)]
    pub role: Role,
    /// The computer it was written on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The GitHub account or the computer it was meant for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    /// Between the computers of this person, not between people.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_computers: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    /// The question it belongs to: what an answer and a closing go back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// The post on the Board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending: Option<QuestionEnding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<Spent>,
}

impl Entry {
    /// Something this side does now.
    pub(super) fn here(act: Act, role: Role) -> Self {
        Self {
            role,
            machine: Some(crate::process::current_hostname()),
            ..Self::new(UtcTimestamp::now(), act)
        }
    }

    fn new(at: UtcTimestamp, act: Act) -> Self {
        Self {
            at,
            act,
            by: None,
            role: Role::Pm,
            machine: None,
            with: None,
            own_computers: false,
            issue: None,
            question: None,
            post: None,
            ending: None,
            spent: None,
        }
    }

    fn is_hand_over(&self) -> bool {
        !self.own_computers
            && matches!(
                self.act,
                Act::Offered | Act::Withdrawn | Act::Declined | Act::TakenUp
            )
    }
}

fn path(root: &Path) -> PathBuf {
    project_store(root).join("project-state/team-record.jsonl")
}

/// Add to the record. What was done stands even when it cannot be recorded.
pub(super) fn add(root: &Path, entry: &Entry) {
    if let Err(error) = append(&path(root), entry) {
        tracing::warn!(%error, act = ?entry.act, "the team record was not written");
    }
}

fn append(path: &Path, entry: &Entry) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("the project state folder"))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let mut line = Vec::new();
    // An earlier write that stopped halfway must not swallow this one.
    if file.seek(SeekFrom::End(0))? > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            line.push(b'\n');
        }
    }
    serde_json::to_writer(&mut line, entry).map_err(io::Error::other)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()
}

/// The lines of the file, oldest first. A line that a newer gwt wrote or that
/// broke off is left out.
fn lines(root: &Path) -> io::Result<Vec<Entry>> {
    match fs::read_to_string(path(root)) {
        Ok(text) => Ok(text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Record what the others did about hand-overs, from a view that was read
/// anyway. Nothing tells this machine of it at the moment it happens.
pub(crate) fn notice(root: &Path, view: &TeamView) {
    if let Err(error) = notice_in(root, view) {
        tracing::warn!(%error, "the team record was not written");
    }
}

fn notice_in(root: &Path, view: &TeamView) -> io::Result<()> {
    if view.hand_overs.is_empty() && view.work.is_empty() {
        return Ok(());
    }
    // The screen and the PM's command can read at the same time.
    let path = path(root);
    let known = lines(root)?;
    if view.hand_overs.is_empty() && !known.iter().any(Entry::is_hand_over) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().expect("the project state folder"))?;
    let _lock = NamedFileLock::acquire(&path.with_extension("lock"), "team_record")?;
    let known = lines(root)?;
    let last = |issue: u64| {
        known
            .iter()
            .rev()
            .find(|entry| entry.is_hand_over() && entry.issue == Some(issue))
    };
    let now = UtcTimestamp::now();
    for offer in &view.hand_overs {
        // Offers between two others are theirs.
        if !offer.from_this_machine && offer.to_this_person != Some(true) {
            continue;
        }
        let Ok(offered_at) = offer.offered_at.parse::<UtcTimestamp>() else {
            continue;
        };
        let entry = |at, act| Entry {
            issue: Some(offer.issue),
            with: Some(offer.to.clone()),
            ..Entry::new(at, act)
        };
        let mut last = last(offer.issue).map(|entry| entry.act);
        let newer = known
            .iter()
            .filter(|entry| entry.is_hand_over() && entry.issue == Some(offer.issue))
            .all(|entry| offered_at.whole_seconds_since(entry.at) > 0);
        if newer {
            append(
                &path,
                &Entry {
                    by: (!offer.from_this_machine)
                        .then(|| offer.from.clone())
                        .flatten(),
                    ..entry(offered_at, Act::Offered)
                },
            )?;
            last = Some(Act::Offered);
        }
        if offer.declined && last == Some(Act::Offered) {
            append(
                &path,
                &Entry {
                    by: Some(offer.to.clone()),
                    ..entry(now, Act::Declined)
                },
            )?;
        }
    }
    for work in &view.work {
        let Some(offer) = last(work.issue).filter(|entry| entry.act == Act::Offered) else {
            continue;
        };
        let taken = work
            .person
            .as_deref()
            .zip(offer.with.as_deref())
            .is_some_and(|(person, to)| person.eq_ignore_ascii_case(to));
        if taken {
            append(
                &path,
                &Entry {
                    by: (!work.this_machine).then(|| work.person.clone()).flatten(),
                    machine: Some(work.machine.clone()),
                    issue: Some(work.issue),
                    with: offer.by.clone(),
                    ..Entry::new(now, Act::TakenUp)
                },
            )?;
        }
    }
    Ok(())
}

/// The latest acts, newest first.
pub(crate) fn read(
    root: &Path,
    account: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<Entry>, String> {
    let mut entries = lines(root).map_err(|error| error.to_string())?;
    let mut spent = HashMap::new();
    entries.retain(|entry| match (&entry.post, entry.spent) {
        (Some(post), Some(cost)) => {
            spent.insert(post.clone(), cost);
            false
        }
        _ => true,
    });
    let store = coordination::load_discussion_store(root).map_err(|error| error.to_string())?;
    for question in store.person_questions() {
        let Some(thread) = &question.person else {
            continue;
        };
        let issue = super::questions::issue_of(&question.owners);
        let asker = account(&question.entry_id);
        let entry = |at, act, post: &str| Entry {
            by: account(post),
            issue,
            question: Some(question.entry_id.clone()),
            post: Some(post.to_string()),
            spent: spent.get(post).copied(),
            ..Entry::new(at, act)
        };
        entries.push(Entry {
            with: Some(thread.to.clone()),
            ..entry(question.asked_at, Act::Asked, &question.entry_id)
        });
        for id in &thread.replies {
            let Some(reply) =
                coordination::load_board_entry(root, id).map_err(|error| error.to_string())?
            else {
                continue;
            };
            let by_person = reply.author_kind == AuthorKind::User;
            entries.push(Entry {
                role: if by_person { Role::Person } else { Role::Pm },
                with: if account(id) == asker {
                    Some(thread.to.clone())
                } else {
                    asker.clone()
                },
                ..entry(reply.created_at, Act::Answered, id)
            });
        }
        if let Some(closing) = &question.closing {
            entries.push(Entry {
                with: Some(thread.to.clone()),
                ending: Some(closing.ending),
                ..entry(closing.at, Act::Closed, &closing.entry_id)
            });
        }
    }
    entries.extend(super::own_questions::record(root)?);
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
    entries.truncate(SHOWN);
    Ok(entries)
}

/// What the answers of this side to each question cost so far.
pub(super) fn spent_by_question(root: &Path) -> io::Result<HashMap<String, Spent>> {
    let mut sums: HashMap<String, Spent> = HashMap::new();
    for entry in lines(root)? {
        if let (Some(question), Some(spent)) = (entry.question, entry.spent) {
            sums.entry(question).or_default().add(spent);
        }
    }
    Ok(sums)
}

/// When the PM last read questions that wait for this side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Reading {
    session: String,
    at: UtcTimestamp,
}

fn reading_path(root: &Path) -> PathBuf {
    project_store(root).join("project-state/team-questions-read.json")
}

/// The PM starts to look at a question that waits for this side.
pub(crate) fn begin(root: &Path, session: &str) {
    let reading = Reading {
        session: session.into(),
        at: UtcTimestamp::now(),
    };
    let path = reading_path(root);
    let written = fs::create_dir_all(path.parent().expect("the project state folder"))
        .and_then(|()| serde_json::to_vec(&reading).map_err(io::Error::other))
        .and_then(|text| gwt_core::atomic_file::write_atomic(&path, &text));
    if let Err(error) = written {
        tracing::warn!(%error, "what the next answer costs will not be known");
    }
}

/// Keep what one answer cost: everything the PM used between reading the
/// question and answering it, so rather too much than too little. Nothing is
/// kept when it is not known.
pub(super) fn keep_cost(root: &Path, session: &str, question: &str, post: &str) {
    let Some(reading) = fs::read(reading_path(root))
        .ok()
        .and_then(|text| serde_json::from_slice::<Reading>(&text).ok())
        .filter(|reading| reading.session == session)
    else {
        return;
    };
    let Some(spent) = spent_since(session, reading.at) else {
        return;
    };
    add(
        root,
        &Entry {
            question: Some(question.into()),
            post: Some(post.into()),
            spent: Some(spent),
            ..Entry::here(Act::Answered, Role::Pm)
        },
    );
}

/// What a session used since `since`, from the tool's own record. `None` for a
/// tool that keeps none.
fn spent_since(session: &str, since: UtcTimestamp) -> Option<Spent> {
    gwt_agent::validate_session_id_path_component(session).ok()?;
    let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml"));
    let session = gwt_agent::Session::load(&path).ok()?;
    let conversation = session
        .agent_session_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())?;
    let events = match crate::scheduler::usage_provider_for_agent(session.agent_id.command())? {
        UsageProvider::ClaudeCode => {
            let home = crate::account_homes::claude_session_home(&session)?;
            let transcript = claude::transcript_for_session(&home, conversation)?;
            parse_claude_events(&fs::read_to_string(transcript).ok()?)
        }
        UsageProvider::Codex => {
            let home = match &session.codex_auth_root {
                Some(root) => root.path.clone(),
                None => codex::codex_home()?,
            };
            let rollout = codex::rollout_for_session(&home, conversation)?;
            parse_codex_events(&fs::read_to_string(rollout).ok()?)
        }
        _ => return None,
    };
    let mut spent = Spent::default();
    for (_, used) in events.iter().filter(|(at, _)| *at > since) {
        // Making a cache is work for the plan; reading from it again is not.
        let made = used.cache_creation.unwrap_or(0).min(used.cached);
        spent.add(Spent {
            new: used.input + used.output + made,
            cached: used.cached - made,
        });
    }
    (spent != Spent::default()).then_some(spent)
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
