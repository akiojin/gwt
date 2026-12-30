//! What may pass over a connection, and which of it is taken in.
//!
//! The other computer says only what was written, to which question. Who wrote
//! it and when is never read from a frame: the first follows from the key the
//! connection was opened with, the second from the clock here.

use gwt_core::coordination::{QuestionEnding, PERSON_QUESTION_REPLIES};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::request_task_sharing::questions::{ASKED_IN_A_DAY, MAX_TEXT_CHARS, OPEN_FOR_A_PERSON};

/// Both sides may write the last allowed post at the same time.
const MOST_REPLIES: usize = 2 * PERSON_QUESTION_REPLIES;
/// What waited on the other side since yesterday arrives with today's.
const MOST_QUESTIONS_IN_A_DAY: usize = 2 * ASKED_IN_A_DAY;

/// One post of a PM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    pub id: Uuid,
    /// The post that asked; its own id for that one.
    pub question: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    pub text: String,
    /// Only the post that closes the question has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending: Option<QuestionEnding>,
}

impl Post {
    pub fn asks(&self) -> bool {
        self.id == self.question
    }
}

/// There is no other word than these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case", deny_unknown_fields)]
pub enum Frame {
    Said {
        post: Post,
    },
    /// The post is stored. It says nothing about who read it.
    Heard {
        id: Uuid,
    },
    /// The post does not fit into what is stored there, and never will.
    Refused {
        id: Uuid,
    },
    /// The person there stopped it. The last word before the end.
    Stopped {},
}

impl Frame {
    pub fn read(text: &str) -> Result<Self, Refused> {
        // An id is a number here, whatever letters it came in.
        let frame: Self = serde_json::from_str(text).map_err(|_| Refused("not a frame"))?;
        let ids = match &frame {
            Self::Said { post } => vec![post.id, post.question],
            Self::Heard { id } | Self::Refused { id } => vec![*id],
            Self::Stopped {} => vec![],
        };
        if !ids.iter().any(Uuid::is_nil) {
            Ok(frame)
        } else {
            Err(Refused("an id"))
        }
    }

    pub fn write(&self) -> String {
        serde_json::to_string(self).expect("a frame is plain data")
    }
}

/// The other computer sent what cannot be taken in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the other computer sent what does not belong here: {0}")]
pub struct Refused(pub &'static str);

/// A question between this computer and the other one that was put directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thread {
    /// The other side asked.
    pub theirs: bool,
    pub closed: bool,
    pub replies: usize,
}

/// What this computer has stored of the talk with one other computer, in one
/// project. It knows nothing of any other question.
pub trait Stored {
    /// Whatever has this id on this computer.
    fn post(&self, id: Uuid) -> Option<Found>;
    fn thread(&self, question: Uuid) -> Option<Thread>;
    /// Questions of the other side that are open.
    fn open(&self) -> usize;
    /// Questions that arrived from it in the last 24 hours.
    fn today(&self) -> usize;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The other side of this talk sent it, with these words.
    Theirs(Post),
    /// Anybody else's, also this computer's own.
    Another,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// To be stored, and only then confirmed.
    New,
    /// Its confirmation was lost.
    Again,
}

/// Whether `post` of the other computer belongs into the talk with it.
pub fn take(stored: &impl Stored, post: &Post) -> Result<Taken, Refused> {
    match stored.post(post.id) {
        Some(Found::Theirs(before)) if before == *post => return Ok(Taken::Again),
        Some(_) => return Err(Refused("an id that is in use")),
        None => {}
    }
    if post.text.trim().is_empty() || post.text.chars().count() > MAX_TEXT_CHARS {
        return Err(Refused("a text of the wrong length"));
    }
    if post.asks() {
        return if post.ending.is_some() {
            Err(Refused("a question that ends"))
        } else if stored.open() >= OPEN_FOR_A_PERSON || stored.today() >= MOST_QUESTIONS_IN_A_DAY {
            Err(Refused("too many questions"))
        } else {
            Ok(Taken::New)
        };
    }
    let thread = stored
        .thread(post.question)
        .ok_or(Refused("an answer to no question of this talk"))?;
    let fits = match post.ending {
        // One that crossed the closing is kept, and changes nothing.
        None => thread.replies < MOST_REPLIES,
        // Only the side that asked closes a question.
        Some(_) => thread.theirs && !thread.closed,
    };
    if fits {
        Ok(Taken::New)
    } else {
        Err(Refused("more than the question allows"))
    }
}

#[cfg(test)]
#[path = "exchange_tests.rs"]
mod tests;
