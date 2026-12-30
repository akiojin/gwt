//! The two sealed letters that lead to a connection: a call and its answer.
//!
//! Each carries one complete SDP description, with the addresses of a computer
//! and the fingerprint of the certificate it will show. Whatever carries the
//! letters is not trusted. A letter names nothing on its outside, and it is as
//! long as any other.
//!
//! An answer holds a secret of its own, the pass. Only the computer that the
//! answer is for can read it, and it shows the pass on the open connection
//! before anything else. So the called computer knows that its caller holds
//! the key it named, even when its own key was stolen.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    seal::{random_key, ComputerKey, SealError, KEY_BYTES},
    store::Other,
};
use crate::mobile_host::mailbox::{MailboxError, SeenConnections, OFFER_WINDOW_SECS};

/// What a letter holds, whatever it says.
const TEXT_BYTES: usize = 8 * 1024;
/// The one-time key, the text and the tag.
pub const LETTER_BYTES: usize = 32 + TEXT_BYTES + 16;
const LENGTH_BYTES: usize = 2;

const CALL: &str = "gwt-direct-call-v1";
const ANSWER: &str = "gwt-direct-answer-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LetterError {
    #[error("the letter is not from this computer, or not for this one")]
    Broken,
    #[error("the letter is too old or too new; check both clocks")]
    Expired,
    #[error("the letter was read before")]
    Replayed,
    #[error("the letter could not be written")]
    Unavailable,
}

impl From<SealError> for LetterError {
    fn from(error: SealError) -> Self {
        match error {
            SealError::Broken => Self::Broken,
            SealError::Unavailable => Self::Unavailable,
        }
    }
}

/// What a caller shows first on the connection. Has no Debug on purpose.
#[derive(Clone)]
pub struct Pass(Zeroizing<[u8; KEY_BYTES]>);

impl Pass {
    pub fn shown(&self) -> String {
        hex::encode(*self.0)
    }

    pub fn is(&self, shown: &str) -> bool {
        self.shown().as_bytes().ct_eq(shown.as_bytes()).into()
    }
}

/// A call as it was read, or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Called {
    pub call: Call,
    /// Of the very letter, which is different for each one.
    digest: [u8; 32],
}

/// What the called computer said of itself.
pub struct Answer {
    pub sdp: String,
    pub pass: Pass,
}

/// One connection that a computer asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub connection_id: Uuid,
    /// Seconds since 1970 on the clock of the caller.
    pub at: u64,
    pub sdp: String,
}

/// This computer and another one, for the project of one repository.
pub struct Pair<'a> {
    pub key: &'a ComputerKey,
    /// The account of this person.
    pub me: &'a str,
    pub other: &'a Other,
    /// GitHub's id of the repository, which a rename does not change.
    pub repository: &'a str,
}

impl Pair<'_> {
    pub fn write_call(&self, call: Call) -> Result<(Vec<u8>, Called), LetterError> {
        let text = serde_json::to_vec(&call).map_err(|_| LetterError::Unavailable)?;
        let letter = self.write(CALL, None, &text)?;
        let digest = Sha256::digest(&letter).into();
        Ok((letter, Called { call, digest }))
    }

    /// Only a call that is really from the other computer is kept in `seen`,
    /// so nobody else can fill it.
    pub fn read_call(
        &self,
        letter: &[u8],
        seen: &mut SeenConnections,
        now: u64,
    ) -> Result<Called, LetterError> {
        let text = self.read(CALL, None, letter)?;
        let call: Call = serde_json::from_slice(&text).map_err(|_| LetterError::Broken)?;
        if call.connection_id.is_nil() || call.sdp.is_empty() {
            return Err(LetterError::Broken);
        }
        if call.at.abs_diff(now) > OFFER_WINDOW_SECS {
            return Err(LetterError::Expired);
        }
        match seen.admit(call.connection_id, call.at, now) {
            Ok(()) => {}
            Err(MailboxError::Replayed) => return Err(LetterError::Replayed),
            Err(_) => return Err(LetterError::Unavailable),
        }
        let digest = Sha256::digest(letter).into();
        Ok(Called { call, digest })
    }

    /// The answer opens only with the very letter it answers.
    pub fn write_answer(&self, called: &Called, sdp: &str) -> Result<(Vec<u8>, Pass), LetterError> {
        let pass = Pass(random_key()?);
        let text = Zeroizing::new([pass.0.as_slice(), sdp.as_bytes()].concat());
        let letter = self.write(ANSWER, Some(called), &text)?;
        Ok((letter, pass))
    }

    pub fn read_answer(&self, called: &Called, letter: &[u8]) -> Result<Answer, LetterError> {
        let text = self.read(ANSWER, Some(called), letter)?;
        let (pass, sdp) = text
            .split_first_chunk::<KEY_BYTES>()
            .ok_or(LetterError::Broken)?;
        Ok(Answer {
            sdp: String::from_utf8(sdp.to_vec()).map_err(|_| LetterError::Broken)?,
            pass: Pass(Zeroizing::new(*pass)),
        })
    }

    /// A tuple in a fixed order. The seal itself is bound to both computers
    /// and to who of them wrote. Keys are public, so anybody can say that one
    /// is theirs. With both accounts in here, a letter does not open under
    /// another name than the one its writer goes by.
    fn purpose(&self, kind: &str, [from, to]: [&str; 2], answered: Option<&Called>) -> Vec<u8> {
        let accounts = [from, to].map(str::to_ascii_lowercase);
        let answered = answered.map(|called| (called.call.connection_id, called.digest));
        serde_json::to_vec(&(kind, self.repository, accounts, answered)).expect("numbers and text")
    }

    fn write(
        &self,
        kind: &str,
        answered: Option<&Called>,
        text: &[u8],
    ) -> Result<Vec<u8>, LetterError> {
        if text.len() > TEXT_BYTES - LENGTH_BYTES {
            return Err(LetterError::Unavailable);
        }
        let mut padded = Zeroizing::new(vec![0; TEXT_BYTES]);
        let length = u16::try_from(text.len()).map_err(|_| LetterError::Unavailable)?;
        padded[..LENGTH_BYTES].copy_from_slice(&length.to_be_bytes());
        padded[LENGTH_BYTES..][..text.len()].copy_from_slice(text);
        let purpose = self.purpose(kind, [self.me, &self.other.account], answered);
        Ok(self.key.seal(&self.other.computer, &purpose, &padded)?)
    }

    fn read(
        &self,
        kind: &str,
        answered: Option<&Called>,
        letter: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, LetterError> {
        if letter.len() != LETTER_BYTES {
            return Err(LetterError::Broken);
        }
        let purpose = self.purpose(kind, [&self.other.account, self.me], answered);
        let mut text = self.key.open(&self.other.computer, &purpose, letter)?;
        let length = usize::from(u16::from_be_bytes([text[0], text[1]]));
        if length > TEXT_BYTES - LENGTH_BYTES {
            return Err(LetterError::Broken);
        }
        text.drain(..LENGTH_BYTES);
        text.truncate(length);
        Ok(text)
    }
}

#[cfg(test)]
#[path = "letter_tests.rs"]
mod tests;
