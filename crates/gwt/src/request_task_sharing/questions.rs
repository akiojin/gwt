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
    cell::OnceCell,
    collections::HashMap,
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

use super::{
    asking::{self, Unsent},
    own_questions,
    people::{self, Talk, Waiting},
    record::{self, Spent},
};
use crate::{
    board_discussions::{self, Reason},
    board_read_receipts::project_store,
    direct_talk::{
        agreement,
        store::{self as direct_talk, Way, Whose},
    },
};

pub(crate) const MAX_TEXT_CHARS: usize = 4_000;
/// The six posts of one question say nothing about how many questions there
/// are, so those have limits of their own.
pub(crate) const OPEN_FOR_A_PERSON: usize = 3;
pub(crate) const ASKED_IN_A_DAY: usize = 10;
/// What an agent reads where a held question stands.
const HELD_NOTE: &str =
    "The person has not agreed yet that the PM behind this post talks with yours. gwt asks them.";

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
    AskComputer {
        /// Another computer of this person, as `own_computers` names it.
        computer: String,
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
    /// This person's other computers, which can be asked by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub own_computers: Vec<String>,
    /// Posts to other people that wait for this person's press.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsent: Vec<Unsent>,
    /// Open ones that this person asked or is asked, oldest first.
    pub questions: Vec<QuestionView>,
}

impl QuestionsView {
    /// What the PM may read: of a question that is held it learns only that it
    /// is there.
    pub(crate) fn for_the_pm(mut self) -> Self {
        for question in &mut self.questions {
            if question.held.is_some() {
                question.text.clear();
                question.replies.clear();
                question.waits_for_this_side = false;
            }
            question.replies.retain(|reply| !reply.held);
        }
        self
    }
}

/// Why a question may not go on for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    /// This person has not agreed that the PM of the one who asks talks with
    /// theirs.
    NotAgreed,
    /// This person stopped the questions with the other one.
    Stopped,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<Held>,
    /// It goes from computer to computer, and nothing of it is on GitHub.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct: Option<Way>,
    /// Between two computers of this person: `from` and `to` are their names.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_computers: bool,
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
    /// How far a post of a direct talk got.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct: Option<Way>,
    /// The PM may not read it: neither of the two sides wrote it, and the
    /// person has not agreed to talk with who did.
    #[serde(skip)]
    pub held: bool,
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

/// Says when, and stays after the questions go on again.
fn last_stop_file(stop: &Path) -> PathBuf {
    stop.with_extension("last")
}

/// When the person last stopped the questions, of this project or of all.
/// What waited to be sent directly at that time never is.
pub(crate) fn last_stop(root: &Path) -> io::Result<Option<UtcTimestamp>> {
    let mut last = None;
    for stop in [stop_file(root), stop_all_file()] {
        match std::fs::read_to_string(last_stop_file(&stop)) {
            Ok(at) => {
                let at = UtcTimestamp::parse_from_rfc3339(&at).map_err(io::Error::other)?;
                last = last.max(Some(at));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(last)
}

fn write_stop(path: PathBuf, stopped: bool) -> io::Result<()> {
    if stopped {
        std::fs::create_dir_all(path.parent().expect("the folder of the stop"))?;
        // First, so that no end in between leaves a stop without its time.
        let now = UtcTimestamp::now().to_rfc3339_nanos();
        gwt_core::atomic_file::write_atomic(&last_stop_file(&path), now.as_bytes())?;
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
    let me = || match me() {
        Some(me) => {
            people::remember_me(root, &me);
            Some(me)
        }
        None => people::me(root),
    };
    let questions = open_questions(root, &board_discussions::accounts(root), me, &|account| {
        people::talk(root, account)
    })?;
    let (own, own_computers) = own_questions::read(root)?;
    Ok(QuestionsView {
        schema_version: 1,
        own_computers,
        unsent: asking::unsent(root).map_err(|error| error.to_string())?,
        sharing: sharing.is_some(),
        stopped: is_stopped(root),
        visibility: sharing.and_then(|sharing| sharing.visibility),
        questions: questions.into_iter().chain(own).collect(),
    })
}

/// What the PM has to look at: each question whose next word is this side's,
/// named together with the post that made it so. Reads only this machine.
pub fn waiting_for_the_pm(root: &Path) -> Vec<String> {
    if is_stopped(root)
        || !(board_discussions::is_enabled(root) || super::configured_remote().is_some())
    {
        return Vec::new();
    }
    let me = people::me(root);
    let view = match read(root, || None) {
        Ok(view) => view,
        Err(error) => {
            tracing::warn!(%error, "the questions of other people could not be read");
            return Vec::new();
        }
    };
    view.questions
        .into_iter()
        .filter(|question| question.held.is_none() && question.waits_for_this_side)
        .filter(|question| match &question.from {
            _ if question.own_computers => true,
            // The computer that asked goes on with the answer.
            Some(from) => !is_me(from, me.as_deref()) && question.to_this_person == Some(true),
            None => true,
        })
        .map(|question| {
            let last = question
                .replies
                .iter()
                .rfind(|reply| !reply.held)
                .map_or(&question.id, |last| &last.id);
            format!("question:{}:{last}", question.id)
        })
        .collect()
}

/// Ask the person about everybody whose question waits for their word. Runs
/// after the Board heard from GitHub, and asks GitHub who this is only once.
pub(crate) fn ask_about_new_people(root: &Path, me: impl FnOnce() -> Option<String>) {
    if !board_discussions::is_enabled(root) || is_stopped(root) {
        return;
    }
    let account = board_discussions::accounts(root);
    let asked_from_elsewhere = coordination::load_discussion_store(root).is_ok_and(|store| {
        store.open_questions().any(|question| {
            question.person.is_some()
                && account(&question.entry_id)
                    .filter(|from| is_account(from))
                    .is_some_and(|from| people::talk(root, &from) == Talk::NotAgreed)
        })
    });
    if !asked_from_elsewhere {
        return;
    }
    let asked = read(root, || people::me(root).or_else(me))
        .and_then(|view| ask_about(root, &view.questions).map_err(|error| error.to_string()));
    if let Err(error) = asked {
        tracing::warn!(%error, "the person was not asked whose PMs may talk");
    }
}

fn ask_about(root: &Path, questions: &[QuestionView]) -> io::Result<()> {
    let mut accounts: Vec<&str> = questions
        .iter()
        .filter(|question| question.held == Some(Held::NotAgreed) && is_account(&question.to))
        .filter_map(|question| question.from.as_deref())
        .filter(|account| is_account(account))
        .collect();
    accounts.sort_unstable();
    accounts.dedup();
    for account in accounts {
        let of_theirs = questions
            .iter()
            .filter(|question| question.from.as_deref() == Some(account));
        let to_me = of_theirs
            .clone()
            .any(|question| question.to_this_person == Some(true));
        let waiting: Vec<Waiting<'_>> = of_theirs
            .map(|question| Waiting {
                issue: question.issue,
                asked_at: question.asked_at,
                to: &question.to,
                text: &question.text,
            })
            .collect();
        people::ask_the_person(root, account, to_me, &waiting)?;
    }
    Ok(())
}

/// Tells of each post whether the agents of this machine may not read it for
/// now: it stands in a question thread, and the person has not agreed to talk
/// with whoever wrote it or asked there. What this side asked lets the one it
/// is put to answer. Every way an agent reads the Board goes through here.
pub(crate) fn holds(root: &Path) -> impl Fn(&BoardEntry) -> bool + '_ {
    let account = board_discussions::accounts(root);
    let me = people::me(root);
    let threads = OnceCell::new();
    // Read once, not again for each reply: the whole Board can be long.
    let named = OnceCell::new();
    move |entry| {
        // Most posts end here, and a prompt has no time to look further. No
        // session leaves its machine with a post.
        if entry.origin_session_id.is_some()
            || (entry.person_question.is_none() && entry.parent_id.is_none())
        {
            return false;
        }
        let threads: &Vec<BoardQuestion> = threads.get_or_init(|| {
            coordination::load_discussion_store(root)
                .inspect_err(|error| tracing::warn!(%error, "the questions could not be read"))
                .map(|store| store.person_questions().cloned().collect())
                .unwrap_or_default()
        });
        let above = |id: &str| -> Result<Option<PersonQuestion>, Unread> {
            let named: &Option<HashMap<String, PersonQuestion>> = named.get_or_init(|| {
                coordination::load_entries_since(root, UtcTimestamp::MIN)
                    .inspect_err(|error| tracing::warn!(%error, "the Board could not be read"))
                    .ok()
                    .map(|entries| {
                        entries
                            .into_iter()
                            .filter_map(|entry| Some((entry.id, entry.person_question?)))
                            .collect()
                    })
            });
            Ok(named.as_ref().ok_or(Unread)?.get(id).cloned())
        };
        let Some((question, to)) = thread_of(entry, threads, &above) else {
            return false;
        };
        let by = account(&entry.id);
        if is_own(by.as_deref(), me.as_deref()) {
            return false;
        }
        let from = account(&question);
        let asked = to.filter(|_| is_own(from.as_deref(), me.as_deref()));
        !(may_read(root, from.as_deref(), None, me.as_deref())
            && may_read(root, by.as_deref(), asked.as_deref(), me.as_deref()))
    }
}

/// The Board could not be read, so nobody can say what a post stands under.
struct Unread;

/// The question to a person that `entry` stands in, and whom it is put to.
/// Whoever types on GitHub names no question, only stands under one.
fn thread_of(
    entry: &BoardEntry,
    threads: &[BoardQuestion],
    above: &dyn Fn(&str) -> Result<Option<PersonQuestion>, Unread>,
) -> Option<(String, Option<String>)> {
    let named = entry.person_question.as_ref().map(|part| &part.question_id);
    let known = threads.iter().find_map(|question| {
        let thread = question.person.as_ref()?;
        let here = match named {
            Some(id) => id == &question.entry_id,
            None => entry.parent_id.as_ref().is_some_and(|parent| {
                parent == &question.entry_id || thread.replies.contains(parent)
            }),
        };
        here.then(|| (question.entry_id.clone(), Some(thread.to.clone())))
    });
    // A question that closed long ago is only on the Board itself.
    known.or_else(|| {
        let parent = named.or(entry.parent_id.as_ref())?;
        match (named, above(parent)) {
            (Some(id), part) => Some((id.clone(), part.ok().flatten().and_then(|part| part.to))),
            (None, Ok(part)) => part.map(|part| (part.question_id, part.to)),
            // It may be under a question, so it is judged as if it were.
            (None, Err(Unread)) => Some((parent.clone(), None)),
        }
    })
}

/// Whether the agents may read what `by` wrote. `asked` is whom this side put
/// the question to: their answer needs no agreement, only no stop.
fn may_read(root: &Path, by: Option<&str>, asked: Option<&str>, me: Option<&str>) -> bool {
    let Some(account) = by.filter(|_| !is_own(by, me)) else {
        return true;
    };
    match people::talk(root, account) {
        Talk::Agreed => true,
        Talk::Stopped => false,
        Talk::Asked | Talk::NotAgreed => is_me(account, asked),
    }
}

/// Put a note in place of the text of each entry that is held, before an agent
/// reads them. Gives back what stood there, with its position.
pub(crate) fn hide_held(root: &Path, entries: &mut [BoardEntry]) -> Vec<(usize, BoardEntry)> {
    let holds = holds(root);
    let mut hidden = Vec::new();
    for (index, entry) in entries.iter_mut().enumerate() {
        if holds(entry) {
            let note = BoardEntry {
                title: None,
                title_summary: None,
                state: None,
                related_topics: Vec::new(),
                body: HELD_NOTE.into(),
                ..entry.clone()
            };
            hidden.push((index, std::mem::replace(entry, note)));
        }
    }
    hidden
}

/// Whether a post of this machine must not leave for GitHub: the person
/// stopped the questions, or those with the other side of this one, or it
/// belongs to a question that is talked over directly.
pub(crate) fn may_not_leave(root: &Path, entry: &BoardEntry, account: &Account) -> bool {
    // What cannot be read may stand under one.
    if direct_talk::is_used(root) && stands_under_direct_talk(root, entry).unwrap_or(true) {
        return true;
    }
    let Some(part) = &entry.person_question else {
        return false;
    };
    if is_stopped(root) {
        return true;
    }
    let to = part.to.clone().or_else(|| {
        let store = coordination::load_discussion_store(root).ok()?;
        Some(
            store
                .question(&part.question_id)?
                .person
                .as_ref()?
                .to
                .clone(),
        )
    });
    [account(&part.question_id), to]
        .into_iter()
        .flatten()
        .any(|other| people::talk(root, &other) == Talk::Stopped)
}

/// Whether `entry` is a post of a direct talk, or stands under one at any depth:
/// it can repeat what was said there.
fn stands_under_direct_talk(root: &Path, entry: &BoardEntry) -> io::Result<bool> {
    let above = |entry: &BoardEntry| {
        let question = entry.person_question.as_ref();
        let question = question.map(|part| part.question_id.clone());
        question.into_iter().chain(entry.parent_id.clone())
    };
    let whose = direct_talk::whose(root)?;
    let mut seen = vec![entry.id.clone()];
    let mut named: Vec<String> = above(entry).collect();
    if whose(&entry.id).is_some() {
        return Ok(true);
    }
    while let Some(id) = named.pop() {
        if whose(&id).is_some() {
            return Ok(true);
        }
        if seen.contains(&id) {
            continue;
        }
        let entry = coordination::load_board_entry(root, &id).map_err(io::Error::other)?;
        named.extend(entry.iter().flat_map(&above));
        seen.push(id);
    }
    Ok(false)
}

/// Another person whose PM talks, or wants to talk, with this one's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonView {
    pub account: String,
    pub talk: Talk,
}

/// Everybody of `questions`, and whom the person decided about on the screen.
pub(super) fn people(root: &Path, questions: &[QuestionView]) -> Vec<PersonView> {
    let me = people::me(root);
    let mut accounts: Vec<String> = questions
        .iter()
        .filter(|question| !question.own_computers)
        .map(|question| match &question.from {
            Some(from) if !is_me(from, me.as_deref()) => from.clone(),
            _ => question.to.clone(),
        })
        .chain(people::decided(root))
        .filter(|account| is_account(account) && !is_me(account, me.as_deref()))
        .collect();
    accounts.sort_by_key(|account| account.to_ascii_lowercase());
    accounts.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    accounts
        .into_iter()
        .map(|account| PersonView {
            talk: people::talk(root, &account),
            account,
        })
        .collect()
}

/// Let the PMs talk, or stop them, with one person. Only the screen calls it.
pub(crate) fn set_person(root: &Path, account: &str, may_talk: bool) -> io::Result<()> {
    if !is_account(account) {
        return Err(io::Error::other(format!(
            "{account:?} is not a GitHub account"
        )));
    }
    people::set(root, account, may_talk)?;
    if !may_talk {
        direct_talk::drop_waiting(root, account, None)?;
    }
    Ok(())
}

fn open_questions(
    root: &Path,
    account: &Account,
    me: impl FnOnce() -> Option<String>,
    talk: &TalkWith,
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
    let whose = direct_talk::whose(root).map_err(|error| error.to_string())?;
    let way = |id: &str| match whose(id)? {
        Whose::Mine { way, .. } => Some(way),
        Whose::Theirs { .. } => Some(Way::Received),
    };
    let spent = record::spent_by_question(root).unwrap_or_default();
    for (question, thread) in open {
        let from = account(&question.entry_id);
        let to_this_person = me.as_deref().map(|me| is_me(&thread.to, Some(me)));
        let own = is_own(from.as_deref(), me.as_deref());
        if !own && to_this_person == Some(false) {
            continue;
        }
        let Some(asked) = load(root, &question.entry_id)? else {
            continue;
        };
        let mut replies = Vec::new();
        for id in &thread.replies {
            if let Some(reply) = load(root, id)? {
                let by = account(id);
                let by_person = reply.author_kind == AuthorKind::User;
                // Only the two sides answer; a third PM was not asked.
                let of_the_two = is_own(by.as_deref(), me.as_deref())
                    || is_me(&thread.to, by.as_deref())
                    || from
                        .as_deref()
                        .is_some_and(|from| is_me(from, by.as_deref()));
                if !by_person && !of_the_two {
                    continue;
                }
                let agreed = || by.as_deref().is_some_and(|by| talk(by) == Talk::Agreed);
                replies.push(ReplyView {
                    held: !of_the_two && !agreed(),
                    from: by,
                    by_person,
                    at: reply.created_at,
                    text: reply.body,
                    direct: way(id),
                    id: reply.id,
                });
            }
        }
        let direct = way(&question.entry_id);
        let (last, last_way) = replies
            .iter()
            .rfind(|reply| !reply.held)
            .map_or((from.as_deref(), direct), |reply| {
                (reply.from.as_deref(), reply.direct)
            });
        shown.push(QuestionView {
            spent: spent.get(&asked.id).copied(),
            id: asked.id,
            issue: issue_of(&question.owners),
            to: thread.to.clone(),
            to_this_person,
            asked_at: question.asked_at,
            text: asked.body,
            agent_replies_left: thread.replies_left(),
            // Nobody answers what the other computer did not take.
            waits_for_this_side: !is_own(last, me.as_deref()) || last_way == Some(Way::Refused),
            held: held(own, from.as_deref(), &thread.to, talk),
            own_computers: false,
            direct,
            from,
            replies,
        });
    }
    Ok(shown)
}

/// The GitHub account behind a post, absent for a post of this machine.
type Account<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// Where an account stands with this person.
type TalkWith<'a> = dyn Fn(&str) -> Talk + 'a;

/// An answer to what this side asked needs no word of the person: they, or
/// their PM for them, asked for it.
fn held(own: bool, from: Option<&str>, to: &str, talk: &TalkWith) -> Option<Held> {
    let with = if own { to } else { from.unwrap_or(to) };
    match talk(with) {
        Talk::Stopped => Some(Held::Stopped),
        Talk::Agreed => None,
        Talk::Asked | Talk::NotAgreed => (!own).then_some(Held::NotAgreed),
    }
}

/// Who writes a post: the registered PM of the project.
#[derive(Debug, Clone, Default)]
pub(crate) struct Writer {
    pub name: String,
    pub origin: BoardOrigin,
}

/// What became of a [`QuestionAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Said {
    /// It is on its way in this question.
    Sent(String),
    /// It goes once the person presses, in this question.
    Shown(String),
}

/// Write one [`QuestionAction`] to the Board, or show it to the person first.
pub(crate) fn act(
    root: &Path,
    writer: Writer,
    action: &QuestionAction,
    me: Option<&str>,
) -> Result<Said, String> {
    if is_stopped(root) {
        return Err(
            "the person stopped the questions between Project Managers; only they start them again, in Project settings under Team"
                .into(),
        );
    }
    if let Some(said) = own_questions::act(root, action) {
        return said.map(Said::Sent);
    }
    let visibility = match board_discussions::sharing(root) {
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
        Some(sharing) => sharing.visibility,
    };
    let account = board_discussions::accounts(root);
    let session = writer.origin.session_id.clone();
    let talk = |other: &str| people::talk(root, other);
    let entry = write(root, writer, action, &account, me, &talk)?;
    let id = entry
        .person_question
        .as_ref()
        .expect("every action names its question")
        .question_id
        .clone();
    let post = entry.id.clone();
    // A yes to an answer is a cost of the same question.
    let to = other_side(root, &entry, &account, me)?;
    let asks = matches!(action, QuestionAction::Ask { .. });
    // A question ends on the way it began, and one that went directly never
    // turns to GitHub by itself.
    let directly = if asks {
        agreement::computer_of(root, &to, UtcTimestamp::now())
    } else {
        direct_talk::talked_with(root, &id)
    }
    .map_err(|error| error.to_string())?;
    let shown = directly.is_none() && asking::needs_a_press(asks, talk(&to), visibility.as_deref());
    if let Some(other) = directly {
        // Ending a question is always possible, also when only this side can
        // know of it.
        if !matches!(action, QuestionAction::Close { .. }) {
            agreement::may_talk(root, &other, UtcTimestamp::now())
                .map_err(|no| format!("{to}'s computer cannot be reached directly: {no}"))?;
        }
        direct_talk::say(root, &other, entry).map_err(|error| error.to_string())?;
    } else if shown {
        asking::show(root, entry, &to, visibility.as_deref())?;
    } else {
        crate::board_provider::post_entry_outcome(root, entry)
            .map_err(|error| error.to_string())?;
    }
    // Only what another person asked is a cost they caused.
    let asked_by_another =
        matches!(action, QuestionAction::Answer { .. }) && !is_own(account(&id).as_deref(), me);
    if asked_by_another {
        record::keep_cost(root, &session, &id, &post);
    }
    Ok(if shown {
        Said::Shown(id)
    } else {
        Said::Sent(id)
    })
}

/// The account a post of this side goes to.
fn other_side(
    root: &Path,
    entry: &BoardEntry,
    account: &Account,
    me: Option<&str>,
) -> Result<String, String> {
    let part = entry
        .person_question
        .as_ref()
        .expect("every action names its question");
    if let Some(to) = &part.to {
        return Ok(to.clone());
    }
    let from = account(&part.question_id);
    if let Some(from) = from.filter(|from| !is_me(from, me)) {
        return Ok(from);
    }
    let store = coordination::load_discussion_store(root).map_err(|error| error.to_string())?;
    store
        .question(&part.question_id)
        .and_then(|question| Some(question.person.as_ref()?.to.clone()))
        .ok_or_else(|| "the question is not put to a person".into())
}

/// What `action` says, when it is not too long.
pub(super) fn text_of(action: &QuestionAction) -> Result<&str, String> {
    let (QuestionAction::Ask { text, .. }
    | QuestionAction::AskComputer { text, .. }
    | QuestionAction::Answer { text, .. }
    | QuestionAction::Close { text, .. }) = action;
    if text.trim().is_empty() {
        return Err("the text is empty".into());
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!(
            "the text is longer than {MAX_TEXT_CHARS} characters"
        ));
    }
    Ok(text)
}

/// Whether one more question may go to `to`: `open` ones are there already, and
/// `today` left this computer in the last 24 hours.
pub(super) fn within_limits(open: usize, today: usize, to: &str) -> Result<(), String> {
    if open >= OPEN_FOR_A_PERSON {
        return Err(format!(
            "{open} questions to {to} are still open; close one, or add to it"
        ));
    }
    if today >= ASKED_IN_A_DAY {
        return Err(format!(
            "{today} questions left this computer in the last 24 hours; tell the person what is still open"
        ));
    }
    Ok(())
}

fn write(
    root: &Path,
    writer: Writer,
    action: &QuestionAction,
    account: &Account,
    me: Option<&str>,
    talk: &TalkWith,
) -> Result<BoardEntry, String> {
    let text = text_of(action)?;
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
        let from = account(id);
        match held(is_own(from.as_deref(), me), from.as_deref(), &thread.to, talk) {
            None => Ok((question, thread)),
            Some(Held::Stopped) => Err(format!(
                "the person stopped the questions with {}; only they start them again, in Project settings under Team",
                from.as_deref().filter(|from| !is_me(from, me)).unwrap_or(&thread.to)
            )),
            Some(Held::NotAgreed) => Err(format!(
                "the person has not agreed that your PM talks with {}'s; gwt asks them in \"Needs you\"",
                from.as_deref().unwrap_or("this person")
            )),
        }
    };
    let mut draft =
        BoardEntryDraft::new(AuthorKind::Agent, writer.name, BoardEntryKind::Status, text);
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
            if talk(to) == Talk::Stopped {
                return Err(format!(
                    "the person stopped the questions with {to}; only they start them again, in Project settings under Team"
                ));
            }
            // What this machine asked, so one that is on another computer of
            // the person has its own count.
            let own: Vec<&BoardQuestion> = store
                .person_questions()
                .filter(|question| account(&question.entry_id).is_none())
                .collect();
            let open = own
                .iter()
                .filter(|question| question.closing.is_none())
                .filter(|question| {
                    let thread = question.person.as_ref();
                    thread.is_some_and(|thread| thread.to.eq_ignore_ascii_case(to))
                })
                .count();
            let day_ago = UtcTimestamp::now() - time::Duration::days(1);
            let today = own
                .iter()
                .filter(|question| question.asked_at > day_ago)
                .count();
            // One that waits for the person's press counts like one that went.
            let (to_them, to_all) =
                asking::waiting_questions(root, to).map_err(|error| error.to_string())?;
            within_limits(open + to_them, today + to_all, to)?;
            draft.kind = BoardEntryKind::Question;
            draft.discussion = Some(BoardDiscussionAct::AskQuestion);
            draft.related_owners = issue.iter().map(u64::to_string).collect();
            Some(to.to_string())
        }
        QuestionAction::AskComputer { .. } => {
            return Err("a computer is not asked through GitHub".into())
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
        introduces: None,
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
