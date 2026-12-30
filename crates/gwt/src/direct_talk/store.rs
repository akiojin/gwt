//! Which posts of this project went, or go, directly between two computers.
//!
//! The posts themselves stand on the Board of this computer like the ones that
//! came over GitHub, so the same rules hide, wake and limit them. This file is
//! what tells whose they are. It is written before the Board, because a post
//! that nobody is named for would count as this computer's own.

use std::{io, path::Path};

use gwt_core::{
    coordination::{
        self, AuthorKind, BoardDiscussionAct, BoardEntry, BoardEntryDraft, BoardEntryKind,
        BoardMention, BoardMentionTargetKind, PersonQuestion,
    },
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{
    exchange::{self, Found, Frame, Post, Refused, Stored, Taken, Thread},
    seal::ComputerId,
};
use crate::{
    board_read_receipts::project_store,
    mobile_host::transport::MAX_FRAME_BYTES,
    request_task_sharing::questions::{self, MAX_TEXT_CHARS},
};

const VERSION: u32 = 1;
/// How long a question that ended stays here.
const KEPT_DAYS: i64 = 90;

/// The person on the other side, as this person agreed to them.
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Other {
    pub account: String,
    pub computer: ComputerId,
}

impl Other {
    /// Names a computer of a person in places that others see. The account is
    /// part of it: whoever says that a key of another person is theirs shares
    /// no place with that person.
    pub fn place(&self) -> String {
        let account = self.account.to_ascii_lowercase();
        hex::encode(Sha256::digest(format!(
            "{account}\0{}",
            String::from(self.computer)
        )))
    }
}

impl std::hash::Hash for Other {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.account.to_ascii_lowercase().hash(state);
        self.computer.hash(state);
    }
}

impl PartialEq for Other {
    /// GitHub does not tell accounts apart by the case of their letters.
    fn eq(&self, other: &Self) -> bool {
        self.computer == other.computer && self.account.eq_ignore_ascii_case(&other.account)
    }
}

/// Goes in place of the words of a closing post that waited at a stop.
const CLOSED: &str = "The question was closed.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    Received,
    /// Written here, and not confirmed by the other computer.
    Waiting,
    Arrived,
    /// It will not be sent any more: the person stopped, or the key is gone.
    Dropped,
    /// The other computer did not take it.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    post: Post,
    with: Other,
    way: Way,
    /// It was sent, so it can be there although nobody confirmed it.
    #[serde(default)]
    left: bool,
    /// By the clock of this computer.
    at: UtcTimestamp,
}

impl Kept {
    /// A question of this side that the other one does not have.
    fn never_there(&self) -> bool {
        self.post.asks() && (self.way == Way::Refused || self.way == Way::Dropped && !self.left)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    posts: Vec<Kept>,
}

#[derive(Debug, thiserror::Error)]
pub enum HearError {
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error("what arrived could not be stored: {0}")]
    Storage(#[from] io::Error),
}

fn path(root: &Path) -> std::path::PathBuf {
    project_store(root).join("project-state/direct-talk.json")
}

/// What was said, without the words that waited when the person last stopped
/// the questions: a later start is no yes to those.
fn load(root: &Path) -> io::Result<Saved> {
    let mut saved = read(root)?;
    if let Some(stopped) = questions::last_stop(root)? {
        saved.drop_waiting(|kept| kept.at <= stopped);
    }
    Ok(saved)
}

fn read(root: &Path) -> io::Result<Saved> {
    let saved: Saved = match std::fs::read(path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    if saved.schema_version != VERSION {
        return Err(io::Error::other("a newer gwt wrote what was said directly"));
    }
    Ok(saved)
}

fn change<T, E: From<io::Error>>(
    root: &Path,
    change: impl FnOnce(&mut Saved) -> Result<T, E>,
) -> Result<T, E> {
    let path = path(root);
    std::fs::create_dir_all(path.parent().expect("the project state folder"))?;
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &path.with_extension("lock"),
        "direct_talk",
    )?;
    let mut saved = load(root)?;
    let result = change(&mut saved)?;
    saved.schema_version = VERSION;
    let bytes = serde_json::to_vec(&saved).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path, &bytes)?;
    Ok(result)
}

impl Saved {
    fn find(&self, id: Uuid) -> Option<&Kept> {
        self.posts.iter().find(|kept| kept.post.id == id)
    }

    fn replies(&self, question: Uuid) -> impl Iterator<Item = &Kept> {
        self.posts
            .iter()
            .filter(move |kept| kept.post.question == question && kept.post.id != question)
    }

    fn is_closed(&self, question: Uuid) -> bool {
        self.replies(question)
            .any(|kept| kept.post.ending.is_some())
    }

    /// Nothing that waits, and that `is` meant, leaves any more. Only that a
    /// question has ended still goes once it may, without the words: it would
    /// stay open on the other side, and count, for ever.
    fn drop_waiting(&mut self, is: impl Fn(&Kept) -> bool) {
        let mut never_there = Vec::new();
        for kept in &mut self.posts {
            if kept.way == Way::Waiting && is(kept) {
                if kept.post.ending.is_some() && !never_there.contains(&kept.post.question) {
                    kept.post.text = CLOSED.into();
                } else {
                    kept.way = Way::Dropped;
                }
            }
            if kept.never_there() {
                never_there.push(kept.post.id);
            }
        }
    }

    /// What was said to questions that ended long ago. That they went directly
    /// stays on record, for as long as the Board can name them.
    fn forget_old(&mut self, now: UtcTimestamp) {
        let long_ago = now - time::Duration::days(KEPT_DAYS);
        let over: Vec<Uuid> = self
            .posts
            .iter()
            .filter(|kept| kept.post.ending.is_some() && kept.at < long_ago)
            .map(|kept| kept.post.question)
            .collect();
        self.posts
            .iter_mut()
            .filter(|kept| kept.way != Way::Waiting && over.contains(&kept.post.question))
            .for_each(|kept| kept.post.text.clear());
    }
}

/// The talk with one computer, for the rules of [`exchange::take`].
struct Talk<'a> {
    root: &'a Path,
    saved: &'a Saved,
    with: &'a Other,
    now: UtcTimestamp,
}

impl Talk<'_> {
    fn asked(&self) -> impl Iterator<Item = &Kept> {
        self.saved.posts.iter().filter(|kept| {
            kept.with == *self.with
                && kept.way == Way::Received
                && kept.post.id == kept.post.question
        })
    }
}

impl Stored for Talk<'_> {
    fn post(&self, id: Uuid) -> Option<Found> {
        match self.saved.find(id) {
            Some(kept) if kept.with == *self.with && kept.way == Way::Received => {
                Some(Found::Theirs(kept.post.clone()))
            }
            Some(_) => Some(Found::Another),
            None => {
                // A Board that cannot be read may have it.
                let on_board = coordination::load_board_entry(self.root, &id.to_string());
                (!matches!(on_board, Ok(None))).then_some(Found::Another)
            }
        }
    }

    fn thread(&self, question: Uuid) -> Option<Thread> {
        let asked = self.saved.find(question)?;
        (asked.post.asks() && asked.with == *self.with).then(|| Thread {
            theirs: asked.way == Way::Received,
            closed: self.saved.is_closed(question),
            replies: self
                .saved
                .replies(question)
                .filter(|kept| kept.post.ending.is_none())
                .count(),
        })
    }

    fn open(&self) -> usize {
        self.asked()
            .filter(|kept| !self.saved.is_closed(kept.post.id))
            .count()
    }

    fn today(&self) -> usize {
        let day_ago = self.now - time::Duration::days(1);
        self.asked().filter(|kept| kept.at > day_ago).count()
    }
}

/// Take in a post of `other` for the person `me`. Gives the word that confirms it, once it is
/// stored for good.
pub fn hear(
    root: &Path,
    me: &str,
    other: &Other,
    post: &Post,
    now: UtcTimestamp,
) -> Result<Frame, HearError> {
    let entry = change(root, |saved| -> Result<_, HearError> {
        saved.forget_old(now);
        let talk = Talk {
            root,
            saved,
            with: other,
            now,
        };
        if exchange::take(&talk, post)? == Taken::New {
            saved.posts.push(Kept {
                post: post.clone(),
                with: other.clone(),
                way: Way::Received,
                left: false,
                at: now,
            });
        }
        let kept = saved.find(post.id).expect("it was just stored");
        Ok(entry_of(kept, me).map_err(io::Error::other)?)
    })?;
    // One that the Board already has is left alone.
    coordination::import_remote_entries(root, vec![entry]).map_err(io::Error::other)?;
    Ok(Frame::Heard { id: post.id })
}

/// What the PM of this computer says to `other`: `entry` as it stands on the
/// Board here. It leaves with the next connection.
pub fn say(root: &Path, other: &Other, entry: BoardEntry) -> io::Result<()> {
    let post = post_of(root, &entry)?;
    // What the other side would refuse is refused here, where the PM hears why.
    if post.text.chars().count() > MAX_TEXT_CHARS
        || (Frame::Said { post: post.clone() }).write().len() > MAX_FRAME_BYTES
    {
        return Err(io::Error::other(
            "the text is too long once private parts are masked; say it in fewer words",
        ));
    }
    change(root, |saved| -> io::Result<()> {
        saved.forget_old(entry.created_at);
        let asked = saved.find(post.question);
        let ended = asked.is_some_and(|asked| matches!(asked.way, Way::Dropped | Way::Refused));
        if ended && post.ending.is_none() {
            return Err(io::Error::other(
                "the question is not sent any more; close it, and ask anew",
            ));
        }
        let never_there = asked.is_some_and(Kept::never_there);
        saved.posts.push(Kept {
            post,
            with: other.clone(),
            // Such a question ends here alone.
            way: if never_there {
                Way::Dropped
            } else {
                Way::Waiting
            },
            left: false,
            at: entry.created_at,
        });
        Ok(())
    })?;
    let id = entry.id.clone();
    coordination::import_remote_entries(root, vec![entry]).map_err(|error| {
        // The PM hears that it failed, so it must not leave after all.
        if let Err(error) = give_up(root, &id) {
            tracing::warn!(%error, "a post that failed may still be sent");
        }
        io::Error::other(error)
    })?;
    Ok(())
}

fn give_up(root: &Path, id: &str) -> io::Result<()> {
    change(root, |saved| {
        let kept = saved.posts.iter_mut();
        kept.filter(|kept| kept.post.id.to_string() == id && kept.way == Way::Waiting)
            .for_each(|kept| kept.way = Way::Dropped);
        Ok(())
    })
}

/// The post to send to `other` now. The next one follows once it arrived.
pub fn next(root: &Path, other: &Other) -> io::Result<Option<Post>> {
    let saved = load(root)?;
    let mut posts = saved.posts.into_iter();
    Ok(posts
        .find(|kept| kept.with == *other && kept.way == Way::Waiting)
        .map(|kept| kept.post))
}

/// Whether `id` may go to `other` now. Written first, so that an end in between
/// does not take it for one that never left. One that is not on the Board is
/// about to be, or gwt ended before that and nobody knows of it here.
pub fn leaves(root: &Path, other: &Other, id: Uuid, now: UtcTimestamp) -> io::Result<bool> {
    let is = |kept: &&Kept| kept.post.id == id && kept.with == *other;
    let saved = load(root)?;
    let Some(kept) = saved.posts.iter().find(is) else {
        return Ok(false);
    };
    if kept.left {
        return Ok(true);
    }
    let on_board = coordination::load_board_entry(root, &id.to_string());
    if on_board.map_err(io::Error::other)?.is_none() {
        if kept.at < now - time::Duration::minutes(1) {
            give_up(root, &id.to_string())?;
        }
        return Ok(false);
    }
    change(root, |saved| {
        let kept = saved.posts.iter_mut().find(|kept| is(&&**kept));
        Ok(kept
            .filter(|kept| kept.way == Way::Waiting)
            .map(|kept| kept.left = true)
            .is_some())
    })
}

pub fn arrived(root: &Path, other: &Other, id: Uuid) -> Result<(), HearError> {
    change(root, |saved| {
        let kept = saved.posts.iter_mut().find(|kept| kept.post.id == id);
        match kept {
            Some(kept) if kept.with == *other && kept.way == Way::Waiting => {
                kept.way = Way::Arrived;
                Ok(())
            }
            Some(kept) if kept.with == *other && kept.way != Way::Received => Ok(()),
            _ => Err(Refused("a word about an unknown post").into()),
        }
    })
}

/// The other computer does not take the post, and would not later. With a
/// question goes all that was to follow it.
pub fn refused(root: &Path, other: &Other, id: Uuid) -> io::Result<()> {
    change(root, |saved| {
        saved
            .posts
            .iter_mut()
            .filter(|kept| kept.with == *other && kept.way == Way::Waiting)
            .filter(|kept| kept.post.id == id || kept.post.question == id)
            .for_each(|kept| kept.way = Way::Refused);
        Ok(())
    })
}

/// Nothing that waits for `account`, or only for one computer of theirs,
/// leaves any more. It stays on the Board.
pub fn drop_waiting(root: &Path, account: &str, only: Option<&ComputerId>) -> io::Result<()> {
    change(root, |saved| {
        saved.drop_waiting(|kept| {
            kept.with.account.eq_ignore_ascii_case(account)
                && only.is_none_or(|only| *only == kept.with.computer)
        });
        Ok(())
    })
}

/// Whether anything was ever said directly in this project.
pub fn is_used(root: &Path) -> bool {
    path(root).exists()
}

/// With whom `question` is talked over directly.
pub fn talked_with(root: &Path, question: &str) -> io::Result<Option<Other>> {
    let Ok(question) = Uuid::parse_str(question) else {
        return Ok(None);
    };
    let posts = load(root)?.posts.into_iter();
    Ok(posts
        .filter(|kept| kept.post.id == question)
        .map(|kept| kept.with)
        .next())
}

/// Whose post the Board entry `id` is, when it went directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whose {
    /// Of this computer, for the PM of this account.
    Mine {
        to: String,
        way: Way,
    },
    Theirs {
        account: String,
    },
}

/// Looks up many entries in one reading of the file.
pub fn whose(root: &Path) -> io::Result<impl Fn(&str) -> Option<Whose>> {
    let saved = load(root)?;
    Ok(move |id: &str| {
        let kept = saved.find(Uuid::parse_str(id).ok()?)?;
        let account = kept.with.account.clone();
        Some(match kept.way {
            Way::Received => Whose::Theirs { account },
            way => Whose::Mine { to: account, way },
        })
    })
}

/// What stands on the Board here for a post of the other side. Everything but
/// the words is what this computer knows by itself.
fn entry_of(kept: &Kept, me: &str) -> Result<BoardEntry, String> {
    let Kept { post, with, at, .. } = kept;
    let asks = post.id == post.question;
    let kind = if asks {
        BoardEntryKind::Question
    } else {
        BoardEntryKind::Status
    };
    let mut draft = BoardEntryDraft::new(AuthorKind::Agent, &with.account, kind, &post.text);
    draft.mentions = vec![BoardMention::new(BoardMentionTargetKind::Agent, "pm")];
    draft.related_owners = post.issue.iter().map(u64::to_string).collect();
    draft.parent_id = (!asks).then(|| post.question.to_string());
    draft.discussion = match post.ending {
        _ if asks => Some(BoardDiscussionAct::AskQuestion),
        Some(ending) => Some(BoardDiscussionAct::CloseQuestion {
            question_id: post.question.to_string(),
            ending,
            evidence: Vec::new(),
        }),
        None => None,
    };
    let mut entry = draft.finalize().map_err(|error| error.to_string())?;
    entry.id = post.id.to_string();
    entry.created_at = *at;
    entry.updated_at = *at;
    entry.person_question = Some(PersonQuestion {
        question_id: post.question.to_string(),
        to: asks.then(|| me.to_string()),
        introduces: None,
    });
    Ok(entry)
}

fn post_of(root: &Path, entry: &BoardEntry) -> io::Result<Post> {
    let wrong = || io::Error::other("only a post to a question goes directly");
    let part = entry.person_question.as_ref().ok_or_else(wrong)?;
    let id = |id: &str| Uuid::parse_str(id).map_err(|_| wrong());
    let owner = entry.related_owners.iter();
    Ok(Post {
        id: id(&entry.id)?,
        question: id(&part.question_id)?,
        issue: owner.filter_map(|owner| owner.parse().ok()).next(),
        text: gwt_core::feedback::mask_shared_text(&entry.body, root),
        ending: match &entry.discussion {
            Some(BoardDiscussionAct::CloseQuestion { ending, .. }) => Some(*ending),
            _ => None,
        },
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
