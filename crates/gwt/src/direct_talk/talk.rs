//! One open connection, for as long as the two PMs have something to say.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gwt_core::timestamp::UtcTimestamp;

use super::{
    agreement::{self, No},
    connection::{Connection, ConnectionError},
    exchange::{Frame, Refused},
    store::{self, HearError, Other},
};

/// How soon a post that was written meanwhile leaves.
const TURN: Duration = Duration::from_secs(1);
/// Nobody said anything for so long, so the connection is not needed.
const SILENCE: Duration = Duration::from_secs(10 * 60);
/// A post that is not confirmed by then did not arrive.
const CONFIRMED_WITHIN: Duration = Duration::from_secs(30);
/// Far more than two PMs write, and too little to keep a computer busy.
const FRAMES_IN_A_MINUTE: usize = 30;

/// Why a connection ended. None of them is an error of this computer alone.
#[derive(Debug, thiserror::Error)]
pub enum End {
    #[error("nothing more to say")]
    Silence,
    #[error(transparent)]
    No(#[from] No),
    #[error("it was stopped on the other side")]
    StoppedThere,
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error("what was said could not be stored: {0}")]
    Storage(#[from] std::io::Error),
    #[error("the other computer did not confirm what it was sent")]
    NotConfirmed,
    #[error(transparent)]
    Connection(#[from] ConnectionError),
}

impl From<HearError> for End {
    fn from(error: HearError) -> Self {
        match error {
            HearError::Refused(refused) => Self::Refused(refused),
            HearError::Storage(error) => Self::Storage(error),
        }
    }
}

/// Whom this connection is between.
#[derive(Debug, Clone)]
pub struct Between {
    pub root: PathBuf,
    /// The account of this person.
    pub me: String,
    pub other: Other,
}

impl Between {
    fn root(&self) -> &Path {
        &self.root
    }

    /// Asked again for every frame, in both directions.
    fn may_talk(&self) -> Result<(), No> {
        agreement::may_talk(self.root(), &self.other, UtcTimestamp::now())
    }
}

/// Carry posts both ways until the connection ends.
pub async fn carry(mut connection: Connection, between: &Between) -> End {
    let end = pass(&mut connection, between).await;
    if matches!(end, End::No(_)) {
        // The only thing they hear of a stop. A gwt that is not connected
        // says nothing to anybody.
        let _ = connection.send(Frame::Stopped {}.write());
        let _ = connection.next(Instant::now()).await;
    }
    connection.close().await;
    end
}

async fn pass(connection: &mut Connection, between: &Between) -> End {
    let mut last_word = Instant::now();
    // The post that is on its way, and since when.
    let mut sent = None;
    let mut minute = (Instant::now(), 0);
    loop {
        if let Err(no) = between.may_talk() {
            return no.into();
        }
        match (&sent, store::next(between.root(), &between.other)) {
            (_, Err(error)) => return error.into(),
            (None, Ok(Some(post))) => {
                let now = UtcTimestamp::now();
                match store::leaves(between.root(), &between.other, post.id, now) {
                    Err(error) => return error.into(),
                    Ok(false) => {}
                    Ok(true) => {
                        sent = Some((post.id, Instant::now()));
                        last_word = Instant::now();
                        if let Err(error) = connection.send(Frame::Said { post }.write()) {
                            return error.into();
                        }
                    }
                }
            }
            (Some((_, since)), _) if since.elapsed() > CONFIRMED_WITHIN => {
                return End::NotConfirmed
            }
            _ => {}
        }
        if last_word.elapsed() > SILENCE {
            return End::Silence;
        }
        let text = match connection.next(Instant::now() + TURN).await {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(error) => return error.into(),
        };
        if minute.0.elapsed() > Duration::from_secs(60) {
            minute = (Instant::now(), 0);
        }
        minute.1 += 1;
        if minute.1 > FRAMES_IN_A_MINUTE {
            return Refused("too much at once").into();
        }
        // It may have been stopped while this was on its way.
        if let Err(no) = between.may_talk() {
            return no.into();
        }
        let frame = match Frame::read(&text) {
            Ok(frame) => frame,
            Err(refused) => return refused.into(),
        };
        let taken = match frame {
            Frame::Stopped {} => return End::StoppedThere,
            Frame::Refused { id } => {
                tracing::warn!(%id, "the other computer did not take a post");
                sent.take_if(|(waiting, _)| *waiting == id);
                store::refused(between.root(), &between.other, id)
                    .map(|()| None)
                    .map_err(HearError::from)
            }
            Frame::Heard { id } => {
                sent.take_if(|(waiting, _)| *waiting == id);
                store::arrived(between.root(), &between.other, id).map(|()| None)
            }
            Frame::Said { post } => {
                last_word = Instant::now();
                let now = UtcTimestamp::now();
                match store::hear(between.root(), &between.me, &between.other, &post, now) {
                    // Two computers can have it different after a stop or a
                    // loss, which is no reason to end what else they say.
                    Err(HearError::Refused(why)) => {
                        tracing::warn!(%why, "a post was not taken");
                        Ok(Some(Frame::Refused { id: post.id }))
                    }
                    heard => heard.map(Some),
                }
            }
        };
        match taken {
            Err(error) => return error.into(),
            Ok(None) => {}
            Ok(Some(receipt)) => {
                if let Err(error) = connection.send(receipt.write()) {
                    return error.into();
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "talk_tests.rs"]
mod tests;
