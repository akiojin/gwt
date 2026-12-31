//! An open connection to one computer, which carries short texts both ways.
//!
//! It exists only between two computers whose letters fit together: each side
//! talks with nobody but the holder of the certificate in the other's letter.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use str0m::{
    net::{Protocol, Receive},
    Event, Input, Output,
};

use super::letter::Pass;
use crate::{
    mobile_host::{
        sockets::HostSockets,
        transport::{HostWebRtcPeer, MAX_FRAME_BYTES},
    },
    mobile_transport::{say_goodbye, DATAGRAM_BYTES},
};

/// How long an open connection may stay without its pass.
const PASS_TIME: Duration = Duration::from_secs(10);
/// Texts that wait for room on the way out.
const MAX_WAITING: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConnectionError {
    #[error("the other computer was not reached directly")]
    Unreachable,
    #[error("the connection ended")]
    Ended,
    #[error("the other computer sent something else than text")]
    Protocol,
    #[error("the caller does not hold the key it named")]
    NoPass,
    #[error("the text is too long, or too many wait")]
    Full,
}

/// Which end of the connection this is.
pub enum Side {
    /// This computer called, and shows the pass from the answer.
    Caller(Pass),
    /// It was called, and reads nothing before this pass.
    Called(Pass),
}

pub struct Connection {
    /// Boxed, because a future that holds a few of them fills a stack.
    peer: Box<HostWebRtcPeer>,
    sockets: HostSockets,
    datagram: Vec<u8>,
    /// When the connection has something to do by itself.
    next: Instant,
    open: bool,
    waiting: VecDeque<String>,
    arrived: VecDeque<String>,
}

impl Connection {
    /// Wait until both sides know each other, at most until `deadline` for the
    /// way between them.
    pub async fn open(
        peer: Box<HostWebRtcPeer>,
        sockets: HostSockets,
        side: Side,
        deadline: Instant,
    ) -> Result<Self, ConnectionError> {
        let mut connection = Self::reach(peer, sockets, deadline).await?;
        match side {
            Side::Caller(pass) => connection.send(pass.shown())?,
            Side::Called(pass) => {
                let first = connection.next(Instant::now() + PASS_TIME).await?;
                if !first.is_some_and(|first| pass.is(&first)) {
                    connection.close().await;
                    return Err(ConnectionError::NoPass);
                }
            }
        }
        Ok(connection)
    }

    async fn reach(
        peer: Box<HostWebRtcPeer>,
        sockets: HostSockets,
        deadline: Instant,
    ) -> Result<Self, ConnectionError> {
        let mut connection = Self {
            peer,
            sockets,
            datagram: vec![0; DATAGRAM_BYTES],
            next: deadline,
            open: false,
            waiting: VecDeque::new(),
            arrived: VecDeque::new(),
        };
        while !connection.open {
            connection.pass_on().await.map_err(out_of_reach)?;
            if connection.open {
                break;
            }
            if Instant::now() >= deadline {
                connection.close().await;
                return Err(ConnectionError::Unreachable);
            }
            connection.wait(deadline).await.map_err(out_of_reach)?;
        }
        Ok(connection)
    }

    /// Send `text` with the next [`Self::next`].
    pub fn send(&mut self, text: String) -> Result<(), ConnectionError> {
        if text.len() > MAX_FRAME_BYTES || self.waiting.len() >= MAX_WAITING {
            return Err(ConnectionError::Full);
        }
        self.waiting.push_back(text);
        Ok(())
    }

    /// The next text of the other computer. None when `until` came first. It
    /// may be given up at any time, and nothing is lost.
    pub async fn next(&mut self, until: Instant) -> Result<Option<String>, ConnectionError> {
        loop {
            let going = self.pass_on().await;
            if let Some(text) = self.arrived.pop_front() {
                return Ok(Some(text));
            }
            going?;
            if Instant::now() >= until {
                return Ok(None);
            }
            self.wait(until).await?;
        }
    }

    /// End it, and say so once.
    pub async fn close(mut self) {
        say_goodbye(&mut self.peer, &self.sockets).await;
    }

    /// Send what can leave now, and take in what arrived.
    async fn pass_on(&mut self) -> Result<(), ConnectionError> {
        loop {
            while self.open {
                let Some(text) = self.waiting.front() else {
                    break;
                };
                match self.peer.try_send_text(text) {
                    Ok(true) => drop(self.waiting.pop_front()),
                    Ok(false) => break,
                    Err(_) => return Err(ConnectionError::Ended),
                }
            }
            match self.peer.poll_output() {
                Err(_) => return Err(ConnectionError::Ended),
                Ok(Output::Transmit(packet)) => {
                    self.sockets
                        .send(packet.source, packet.destination, &packet.contents)
                        .await;
                }
                Ok(Output::Event(Event::ChannelOpen(..))) => self.open = true,
                Ok(Output::Event(Event::ChannelData(data))) => {
                    let text = (!data.binary).then_some(data.data);
                    let Some(text) = text.and_then(|text| String::from_utf8(text).ok()) else {
                        self.peer.close();
                        return Err(ConnectionError::Protocol);
                    };
                    self.arrived.push_back(text);
                }
                Ok(Output::Event(_)) => {}
                Ok(Output::Timeout(next)) => {
                    self.next = next;
                    let alive = self.peer.is_alive();
                    return alive.then_some(()).ok_or(ConnectionError::Ended);
                }
            }
        }
    }

    /// Until a datagram arrives, or the connection has something to do.
    async fn wait(&mut self, until: Instant) -> Result<(), ConnectionError> {
        let input = tokio::select! {
            received = self.sockets.recv_from(&mut self.datagram) => {
                let (length, source, destination) =
                    received.map_err(|_| ConnectionError::Ended)?;
                let Ok(contents) = self.datagram[..length].try_into() else {
                    return Ok(());
                };
                let receive = Receive { proto: Protocol::Udp, source, destination, contents };
                Input::Receive(Instant::now(), receive)
            }
            () = tokio::time::sleep_until(self.next.min(until).into()) => {
                Input::Timeout(Instant::now())
            }
        };
        self.peer
            .handle_input(input)
            .map_err(|_| ConnectionError::Ended)
    }
}

/// Before the connection stood, its end means that it never did.
fn out_of_reach(error: ConnectionError) -> ConnectionError {
    match error {
        ConnectionError::Ended => ConnectionError::Unreachable,
        error => error,
    }
}

#[cfg(test)]
#[path = "connection_tests.rs"]
pub(super) mod tests;
