//! From a verified mailbox offer to an authenticated session (Issue #6476,
//! FR-018 to FR-021).
//!
//! The mailbox carries one offer and one answer. Everything that identifies a
//! phone happens afterwards on the DTLS channel those two set up, bound to its
//! verified peer: pairing (the phone proves its new key, the person approves it
//! on this PC) and the device key challenge that yields a session. Frames
//! follow [`SignalSequence`]; until the challenge is answered nothing else is
//! read. Dropping a handshake withdraws its unapproved pairing.

use super::{
    mailbox::VerifiedOffer,
    signal::{BrowserSignal, HostSignal, SignalSequence},
    sockets::HostSockets,
    transport::HostWebRtcPeer,
};
use crate::{
    mobile_connection::{
        AuthenticationChallenge, AuthorizationError, HostBinding, MobileAuthorization,
        MobileConnection, PeerBinding,
    },
    mobile_transport::{say_goodbye, MobileSession, DATAGRAM_BYTES},
};
use gwt_core::repo_hash::ProjectKey;
use sha2::{Digest as _, Sha256};
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex, RwLock, RwLockWriteGuard},
    time::{Duration, Instant},
};
use str0m::{
    net::{Protocol, Receive},
    Candidate, Event, Input, Output,
};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Longest wait for the direct channel once the answer is written.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for each reply the phone gives without a person.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// Addresses of one phone this PC tries by itself. str0m sends about ten small
/// checks to each within 20 seconds, and no more than 20 a second in all.
const MAX_PHONE_ADDRESSES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HandshakeError {
    #[error("this PC has no address a phone could reach")]
    NoAddress,
    #[error("the phone's connection offer is unusable")]
    Offer,
    #[error("the phone and this PC could not reach each other directly on these networks")]
    Unreachable,
    #[error("the phone closed the connection")]
    Closed,
    #[error("the phone broke the pairing protocol")]
    Protocol,
    #[error("the phone did not answer in time")]
    Timeout,
    #[error("the pairing was refused or expired on this PC")]
    Refused,
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
}

/// What the verified mailbox sender may do on this connection.
pub enum Purpose {
    Pair {
        invite_id: [u8; 32],
        project: ProjectKey,
        /// The invite's own expiry bounds the wait for a person.
        expires_at: u64,
    },
    Reconnect {
        device_id: String,
    },
}

/// A phone that proved its new key and waits for the person at this PC.
/// Everything here is safe to show.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WaitingPhone {
    pub request_id: String,
    pub name: String,
    pub project: String,
    /// Shown on both screens, so that the person approves the phone in hand.
    pub check_code: String,
    pub expires_at: u64,
    /// The PC's own window for this phone is open.
    #[serde(default)]
    pub asking: bool,
    /// The phone's page is not in front now, so that nothing answers there.
    #[serde(default)]
    pub away: bool,
    /// Why that window gave no answer, in words.
    #[serde(default)]
    pub problem: Option<String>,
}

/// The PC's answer to one [`WaitingPhone`].
struct Approved {
    device_id: String,
    expires_at: u64,
}

struct Desk {
    phone: WaitingPhone,
    decision: oneshot::Sender<Approved>,
}

/// Where a proven pairing waits for the PC. One at a time: a QR code admits
/// one phone, and a second would only confuse the person approving.
#[derive(Default, Clone)]
pub struct PairingDesk(Arc<Mutex<Option<Desk>>>);

impl PairingDesk {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Desk>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn waiting(&self) -> Option<WaitingPhone> {
        let mut desk = self.lock();
        if desk.as_ref().is_some_and(|desk| desk.decision.is_closed()) {
            *desk = None;
        }
        desk.as_ref().map(|desk| desk.phone.clone())
    }

    pub fn is_waiting(&self, request_id: &str) -> bool {
        self.waiting()
            .is_some_and(|phone| phone.request_id == request_id)
    }

    /// The phone to open the PC's window for; `None` while one is open.
    pub(super) fn ask(&self, request_id: &str) -> Option<WaitingPhone> {
        let mut desk = self.lock();
        let phone = &mut desk.as_mut()?.phone;
        if phone.request_id != request_id || phone.asking {
            return None;
        }
        (phone.asking, phone.problem) = (true, None);
        Some(phone.clone())
    }

    /// The window closed without an answer.
    pub(super) fn ask_again(&self, request_id: &str, problem: String) {
        if let Some(desk) = self.lock().as_mut() {
            if desk.phone.request_id == request_id {
                (desk.phone.asking, desk.phone.problem) = (false, Some(problem));
            }
        }
    }

    fn put_aside(&self, request_id: &str) {
        if let Some(desk) = self.lock().as_mut() {
            desk.phone.away |= desk.phone.request_id == request_id;
        }
    }

    fn put(&self, phone: WaitingPhone) -> Option<oneshot::Receiver<Approved>> {
        let mut desk = self.lock();
        if desk.as_ref().is_some_and(|desk| !desk.decision.is_closed()) {
            return None;
        }
        let (decision, receiver) = oneshot::channel();
        *desk = Some(Desk { phone, decision });
        Some(receiver)
    }

    /// Trusted PC control only. `approve` must save the device before it
    /// returns; the phone learns of the approval only after that.
    pub fn approve<E>(
        &self,
        request_id: &str,
        approve: impl FnOnce() -> Result<(String, u64), E>,
    ) -> Option<Result<String, E>> {
        let mut slot = self.lock();
        if slot.as_ref()?.phone.request_id != request_id {
            return None;
        }
        Some(approve().map(|(device_id, expires_at)| {
            if let Some(desk) = slot.take() {
                let _ = desk.decision.send(Approved {
                    device_id: device_id.clone(),
                    expires_at,
                });
            }
            device_id
        }))
    }

    /// Refuse the waiting phone; its connection ends.
    pub fn refuse(&self, request_id: &str) -> bool {
        let mut desk = self.lock();
        let found = desk
            .as_ref()
            .is_some_and(|desk| desk.phone.request_id == request_id);
        if found {
            *desk = None;
        }
        found
    }

    pub fn clear(&self) {
        *self.lock() = None;
    }
}

/// Six digits both screens derive from the exact bytes the phone signed.
pub fn check_code(signing_payload: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gwt-mobile-check-v1\0");
    digest.update(signing_payload);
    let digest = digest.finalize();
    let number = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    format!("{:06}", number % 1_000_000)
}

/// Whether this PC sends to an address only because the phone named it. Not to
/// loopback, to many at once, or to the ports of well-known services: a phone
/// is at none of them, and one that sends first is answered anyway.
pub(crate) fn worth_trying(ip: IpAddr, port: u16) -> bool {
    let ip = as_reached(ip);
    let here_or_many = ip.is_loopback() || ip.is_unspecified() || ip.is_multicast();
    port >= 1024
        && !here_or_many
        && match ip {
            // Nothing is at 0.x.x.x, nor from 240.0.0.0 on.
            IpAddr::V4(ip) => !ip.is_link_local() && (1..240).contains(&ip.octets()[0]),
            IpAddr::V6(ip) => !ip.is_unicast_link_local(),
        }
}

/// The IPv4 address behind one written as an IPv6 one, plain or for a
/// translator.
pub(crate) fn as_reached(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => match ip.segments() {
            [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
                Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)).into()
            }
            _ => IpAddr::V6(ip),
        },
        ip => ip,
    }
}

/// The phone's offer with only the addresses this PC tries by itself. Phones
/// hide their local address behind an mDNS name this PC does not resolve, and
/// one such line makes the whole SDP unreadable to str0m. The phone still
/// reaches this PC, which learns its address from that.
fn with_addresses_to_try(sdp: &str) -> String {
    only_addresses(sdp, MAX_PHONE_ADDRESSES, worth_trying)
}

/// `sdp` with at most `left` candidates, all of them UDP at an address that
/// is `allowed`.
pub(crate) fn only_addresses(
    sdp: &str,
    mut left: usize,
    allowed: impl Fn(IpAddr, u16) -> bool,
) -> String {
    sdp.split_inclusive('\n')
        .filter(|line| {
            if !line.starts_with("a=candidate:") {
                return true;
            }
            // The same fields as str0m reads.
            let fields: Vec<_> = line.split(' ').collect();
            let [_, _, protocol, _, ip, port, ..] = fields[..] else {
                return false;
            };
            let usable = protocol.eq_ignore_ascii_case("udp")
                && matches!((ip.parse(), port.parse()), (Ok(ip), Ok(port)) if allowed(ip, port))
                && left > 0;
            left -= usize::from(usable);
            usable
        })
        .collect()
}

pub struct Handshake {
    peer: Option<HostWebRtcPeer>,
    sockets: Option<HostSockets>,
    connection_id: Uuid,
    purpose: Purpose,
    authorization: Arc<RwLock<MobileAuthorization>>,
    desk: PairingDesk,
    sequence: SignalSequence,
    datagram: Vec<u8>,
}

impl Drop for Handshake {
    fn drop(&mut self) {
        self.authorization
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .close_pairing_connection(self.connection_id);
    }
}

impl Handshake {
    /// Admit the verified offer on the PC's ledger and prepare the answer SDP
    /// to sign into the mailbox.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        host: HostBinding,
        offer: &VerifiedOffer,
        purpose: Purpose,
        sockets: HostSockets,
        candidates: Vec<Candidate>,
        authorization: Arc<RwLock<MobileAuthorization>>,
        desk: PairingDesk,
        now: u64,
    ) -> Result<(Self, String), HandshakeError> {
        if candidates.is_empty() {
            return Err(HandshakeError::NoAddress);
        }
        let mut sequence = match &purpose {
            Purpose::Pair { .. } => SignalSequence::claimed(),
            Purpose::Reconnect { .. } => SignalSequence::reconnected(),
        };
        {
            let mut authority = authorization
                .write()
                .map_err(|_| AuthorizationError::Unavailable)?;
            match &purpose {
                Purpose::Pair { invite_id, .. } => {
                    authority.claim_invite(*invite_id, offer.connection_id, now)?;
                }
                Purpose::Reconnect { device_id } => {
                    authority.claim_reconnect(device_id, offer.connection_id, now)?;
                }
            }
        }
        let sdp = with_addresses_to_try(&offer.sdp);
        let (peer, answer) = HostWebRtcPeer::accept_offer_at(
            host,
            offer.connection_id,
            &sdp,
            candidates,
            Instant::now(),
        )
        .map_err(|_| HandshakeError::Offer)?;
        let offered = serde_json::json!({"type": "offer", "sdp": sdp}).to_string();
        sequence
            .accept(&offered)
            .and_then(|_| {
                sequence.send(&HostSignal::Answer {
                    sdp: answer.clone(),
                })
            })
            .map_err(|_| HandshakeError::Offer)?;
        Ok((
            Self {
                peer: Some(peer),
                sockets: Some(sockets),
                connection_id: offer.connection_id,
                purpose,
                authorization,
                desk,
                sequence,
                datagram: vec![0; DATAGRAM_BYTES],
            },
            answer,
        ))
    }

    /// Bring up the channel, pair if this is a pairing, and authenticate the
    /// device. Returns the session with its device ID; no session when the
    /// phone was approved but is not there now. It then connects by itself, as
    /// any approved phone does.
    pub async fn finish(
        mut self,
        now: impl Fn() -> u64,
    ) -> Result<(Option<MobileSession>, String), HandshakeError> {
        let result = self.establish(now).await;
        if result.is_err() {
            // So that a refused phone says so at once, not after a timeout.
            if let (Some(peer), Some(sockets)) = (self.peer.as_mut(), self.sockets.as_ref()) {
                say_goodbye(peer, sockets).await;
            }
        }
        result
    }

    async fn establish(
        &mut self,
        now: impl Fn() -> u64,
    ) -> Result<(Option<MobileSession>, String), HandshakeError> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        match self
            .wait(deadline, |step| match step {
                Step::Open => Some(Ok(())),
                Step::Frame(_) => Some(Err(HandshakeError::Protocol)),
            })
            .await
        {
            Err(HandshakeError::Timeout | HandshakeError::Closed) => {
                return Err(HandshakeError::Unreachable)
            }
            other => other?,
        }
        let binding = self.binding()?;
        let (device_id, paired) = match &self.purpose {
            Purpose::Reconnect { device_id } => (device_id.clone(), false),
            Purpose::Pair {
                project,
                expires_at,
                ..
            } => {
                let (project, expires_at) = (project.clone(), *expires_at);
                match self.pair(&binding, project, expires_at, &now).await? {
                    Approval::Here(device_id) => (device_id, true),
                    Approval::Away(device_id) => return Ok((None, device_id)),
                }
            }
        };
        match self.authenticate(&binding, &device_id, &now).await {
            Ok(session) => Ok((Some(session), device_id)),
            // The person's approval stands; only this connection is over.
            Err(HandshakeError::Timeout | HandshakeError::Closed) if paired => {
                Ok((None, device_id))
            }
            Err(error) => Err(error),
        }
    }

    async fn pair(
        &mut self,
        binding: &PeerBinding,
        project: ProjectKey,
        invite_expires_at: u64,
        now: &impl Fn() -> u64,
    ) -> Result<Approval, HandshakeError> {
        let BrowserSignal::PairRequest {
            name,
            public_key,
            project: named,
        } = self.reply().await?
        else {
            return Err(HandshakeError::Protocol);
        };
        // The QR code decides the Project; the phone only repeats it.
        if named != project.as_str() {
            return Err(HandshakeError::Protocol);
        }
        let (request, challenge) = self.authority()?.request_pairing_peer_bound(
            &name,
            &public_key,
            project,
            binding,
            now(),
        )?;
        let check_code = check_code(&challenge.signing_payload);
        self.send(HostSignal::PairChallenge {
            request_id: request.id.clone(),
            signing_payload: text(challenge)?,
        })?;
        let BrowserSignal::PairProof {
            request_id,
            signature,
        } = self.reply().await?
        else {
            return Err(HandshakeError::Protocol);
        };
        let request = self
            .authority()?
            .prove_pairing(&request_id, binding, &signature, now())?;
        let expires_at = request.expires_at.min(invite_expires_at);
        let mut decision = self
            .desk
            .put(WaitingPhone {
                request_id: request.id,
                name: request.name,
                project: request.project.to_string(),
                check_code,
                expires_at,
                asking: false,
                away: false,
                problem: None,
            })
            .ok_or(HandshakeError::Refused)?;
        let wait = Duration::from_secs(expires_at.saturating_sub(now()));
        let until = Instant::now() + wait;
        // The connection stays alive while the person decides. The phone has
        // nothing to say meanwhile.
        let approved = tokio::select! {
            biased;
            approved = &mut decision => approved.map_err(|_| HandshakeError::Refused)?,
            ended = self.wait(until, |_| Some(Err::<(), _>(HandshakeError::Protocol))) => {
                match ended {
                    // A phone stops a page that is not in front, for example
                    // while the person looks at this PC on that same phone.
                    // The person may still decide until the code's own end:
                    // what they approve is the key that signed the number both
                    // screens showed, and no other phone can prove that key.
                    Err(HandshakeError::Closed) if self.fell_silent() => {
                        self.desk.put_aside(&request_id);
                    }
                    Err(HandshakeError::Timeout) | Ok(()) => return Err(HandshakeError::Refused),
                    Err(error) => return Err(error),
                }
                return match tokio::time::timeout_at(until.into(), decision).await {
                    Ok(Ok(approved)) => Ok(Approval::Away(approved.device_id)),
                    _ => Err(HandshakeError::Refused),
                };
            }
        };
        self.authority()?
            .claim_reconnect(&approved.device_id, self.connection_id, now())?;
        let told = self.send(HostSignal::Paired {
            device_id: approved.device_id.clone(),
            expires_at: approved.expires_at,
        });
        Ok(match told {
            Ok(()) => Approval::Here(approved.device_id),
            Err(_) => Approval::Away(approved.device_id),
        })
    }

    fn fell_silent(&self) -> bool {
        self.peer.as_ref().is_some_and(HostWebRtcPeer::fell_silent)
    }

    async fn authenticate(
        &mut self,
        binding: &PeerBinding,
        device_id: &str,
        now: &impl Fn() -> u64,
    ) -> Result<MobileSession, HandshakeError> {
        let (challenge, project) = {
            let mut authority = self.authority()?;
            let project = authority
                .devices()
                .into_iter()
                .find(|device| device.id() == device_id)
                .map(|device| ProjectKey::parse(device.project()))
                .ok_or(AuthorizationError::UnknownDevice)?
                .map_err(|_| AuthorizationError::InvalidDevice)?;
            let issued = authority.challenge_peer_bound(device_id, &project, binding, now())?;
            (issued, project)
        };
        let issued = challenge.id.clone();
        self.send(HostSignal::AuthChallenge {
            challenge_id: issued.clone(),
            signing_payload: text(challenge)?,
        })?;
        let BrowserSignal::AuthProof { signature, .. } = self.reply().await? else {
            return Err(HandshakeError::Protocol);
        };
        let session =
            self.authority()?
                .authenticate_peer_bound(&issued, binding, &signature, now())?;
        let (Some(peer), Some(socket)) = (self.peer.take(), self.sockets.take()) else {
            return Err(HandshakeError::Closed);
        };
        Ok(MobileSession {
            peer,
            socket,
            connection: Arc::new(MobileConnection::new(self.authorization.clone(), session)),
            client_id: format!("mobile-{}", self.connection_id),
            project,
        })
    }

    fn authority(&self) -> Result<RwLockWriteGuard<'_, MobileAuthorization>, HandshakeError> {
        self.authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable.into())
    }

    fn binding(&mut self) -> Result<PeerBinding, HandshakeError> {
        self.peer
            .as_mut()
            .and_then(HostWebRtcPeer::peer_binding)
            .ok_or(HandshakeError::Closed)
    }

    fn send(&mut self, signal: HostSignal) -> Result<(), HandshakeError> {
        let frame = self
            .sequence
            .send(&signal)
            .map_err(|_| HandshakeError::Protocol)?;
        let sent = self
            .peer
            .as_mut()
            .ok_or(HandshakeError::Closed)?
            .try_send_text(&frame)
            .map_err(|_| HandshakeError::Closed)?;
        // These few small frames always fit an idle channel's buffer.
        sent.then_some(()).ok_or(HandshakeError::Closed)
    }

    async fn reply(&mut self) -> Result<BrowserSignal, HandshakeError> {
        let frame = self
            .wait(Instant::now() + REPLY_TIMEOUT, |step| match step {
                Step::Frame(frame) => Some(Ok(frame)),
                Step::Open => None,
            })
            .await?;
        self.sequence
            .accept(&frame)
            .map_err(|_| HandshakeError::Protocol)
    }

    /// Drive the connection until `take` accepts a step. Cancel safe: every
    /// datagram and step is handled before the next await.
    async fn wait<T>(
        &mut self,
        until: Instant,
        mut take: impl FnMut(Step) -> Option<Result<T, HandshakeError>>,
    ) -> Result<T, HandshakeError> {
        let (Some(peer), Some(sockets)) = (self.peer.as_mut(), self.sockets.as_ref()) else {
            return Err(HandshakeError::Closed);
        };
        loop {
            let next = loop {
                match peer.poll_output().map_err(|_| HandshakeError::Closed)? {
                    Output::Transmit(packet) => {
                        sockets
                            .send(packet.source, packet.destination, &packet.contents)
                            .await;
                    }
                    Output::Timeout(next) => break next,
                    Output::Event(event) => {
                        let step = match event {
                            Event::ChannelOpen(_, _) => Step::Open,
                            Event::ChannelData(data) if data.binary => {
                                return Err(HandshakeError::Protocol)
                            }
                            Event::ChannelData(data) => Step::Frame(
                                String::from_utf8(data.data)
                                    .map_err(|_| HandshakeError::Protocol)?,
                            ),
                            _ => continue,
                        };
                        if let Some(result) = take(step) {
                            return result;
                        }
                    }
                }
            };
            if !peer.is_alive() {
                return Err(HandshakeError::Closed);
            }
            if Instant::now() >= until {
                return Err(HandshakeError::Timeout);
            }
            tokio::select! {
                received = sockets.recv_from(&mut self.datagram) => {
                    let (len, source, destination) =
                        received.map_err(|_| HandshakeError::Closed)?;
                    let Ok(contents) = self.datagram[..len].try_into() else {
                        continue;
                    };
                    let input = Input::Receive(
                        Instant::now(),
                        Receive { proto: Protocol::Udp, source, destination, contents },
                    );
                    peer.handle_input(input).map_err(|_| HandshakeError::Closed)?;
                }
                () = tokio::time::sleep_until(next.min(until).into()) => {
                    peer.handle_input(Input::Timeout(Instant::now()))
                        .map_err(|_| HandshakeError::Closed)?;
                }
            }
        }
    }
}

/// Where the approved phone was when the person allowed it.
enum Approval {
    Here(String),
    Away(String),
}

enum Step {
    Open,
    Frame(String),
}

fn text(challenge: AuthenticationChallenge) -> Result<String, HandshakeError> {
    String::from_utf8(challenge.signing_payload).map_err(|_| AuthorizationError::Unavailable.into())
}

#[cfg(test)]
mod tests {
    use super::{check_code, with_addresses_to_try, MAX_PHONE_ADDRESSES};

    #[test]
    fn both_screens_derive_the_same_number() {
        // The same vector as `web-mobile/__tests__/link.test.mjs`.
        assert_eq!(check_code(br#"["gwt-mobile-pair-v1","example"]"#), "033817");
    }

    #[test]
    fn only_candidates_hidden_behind_a_name_are_left_out() {
        let sdp = "v=0\r\na=candidate:1 1 udp 2113937151 0b1a2c3d.local 54400 typ host\r\na=candidate:2 1 udp 1677729535 203.0.113.7 54400 typ srflx raddr 0.0.0.0 rport 0\r\na=candidate:3 1 udp 2113937151 2001:db8::7 54401 typ host\r\n";
        let kept = with_addresses_to_try(sdp);
        assert!(!kept.contains(".local"));
        assert_eq!(kept.lines().count(), 3);
    }

    #[test]
    fn the_pc_tries_only_a_bounded_number_of_addresses_a_phone_can_be_at() {
        let line = |ip: &str, port: u16, protocol: &str| {
            format!("a=candidate:1 1 {protocol} 1677729535 {ip} {port} typ host\r\n")
        };
        // Another device of the same network, and the same PC's own browser.
        for ip in ["203.0.113.7", "192.168.1.20", "10.0.0.5", "fd00::7"] {
            let offered = line(ip, 54400, "udp");
            assert_eq!(with_addresses_to_try(&offered), offered);
        }
        for offered in [
            line("127.0.0.1", 54400, "udp"),
            line("::1", 54400, "udp"),
            line("::ffff:127.0.0.1", 54400, "udp"),
            line("0.0.0.0", 54400, "udp"),
            line("169.254.169.254", 54400, "udp"),
            line("fe80::7", 54400, "udp"),
            line("224.0.0.251", 5353, "udp"),
            line("ff02::fb", 5353, "udp"),
            line("255.255.255.255", 54400, "udp"),
            line("0.1.2.3", 54400, "udp"),
            line("240.0.0.1", 54400, "udp"),
            line("::127.0.0.1", 54400, "udp"),
            line("64:ff9b::7f00:1", 54400, "udp"),
            line("203.0.113.7", 53, "udp"),
            line("203.0.113.7", 54400, "tcp"),
            "a=candidate:1 1 udp\r\n".to_owned(),
        ] {
            assert_eq!(with_addresses_to_try(&offered), "", "{offered}");
        }
        // One space ends a field, and nothing else does.
        for between in ["\t", "  ", "\u{b}", "\u{a0}"] {
            let first = format!("1 1 udp 1 203.0.113.7 54400 {between}").replace(' ', between);
            let offered = line("127.0.0.1", 54400, "udp").replacen('1', &first, 1);
            assert_eq!(with_addresses_to_try(&offered), "", "{offered}");
        }
        let many: String = (0..100)
            .map(|n| line("203.0.113.7", 2000 + n, "udp"))
            .collect();
        let kept = with_addresses_to_try(&many);
        assert_eq!(kept.lines().count(), MAX_PHONE_ADDRESSES);
        assert!(many.starts_with(&kept));
    }
}
