//! One Host-side WebRTC exchange, driven by the caller's packet and timer loop.
//!
//! A verified DTLS connection establishes peer identity. The Host still owns
//! device authorization, the registration lease, and the lifetime of each
//! connection using that identity.

use std::{sync::Arc, time::Instant};

use str0m::{
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    channel::{ChannelId, Reliability},
    crypto::{self, Fingerprint},
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
};
use uuid::Uuid;

use super::signal::{MAX_CANDIDATES, MAX_PAYLOAD_BYTES};
use crate::mobile_connection::{HostBinding, PeerBinding};

/// Largest DataChannel frame the Host sends or receives.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum HostWebRtcError {
    #[error("invalid mobile WebRTC offer")]
    Offer,
    #[error("invalid mobile WebRTC connection ID")]
    ConnectionId,
    #[error("mobile WebRTC transport failed")]
    Transport,
    #[error("unusable mobile WebRTC candidate")]
    Candidate,
    #[error("invalid mobile WebRTC data channel")]
    Channel,
    #[error("mobile WebRTC data channel frame exceeds the size limit")]
    TooLarge,
}

/// Longest ICE name of a phone. Browsers use 4 to 8 characters.
const MAX_ICE_NAME_BYTES: usize = 64;

/// Owns the RTC so callers cannot change its certificate verification policy.
pub struct HostWebRtcPeer {
    rtc: Rtc,
    host: HostBinding,
    connection_id: Uuid,
    offered_fingerprint: Fingerprint,
    offered_mid: String,
    remote_candidates: usize,
    /// When this peer was made, until str0m was told the time once.
    unstarted: Option<Instant>,
    dtls_connected: bool,
    fell_silent: bool,
    hung_up: bool,
    channel_id: Option<ChannelId>,
}

impl HostWebRtcPeer {
    /// Accept one enabled DataChannel media line and generate the Host answer.
    /// The Host identity, connection ID, and local candidate come from the
    /// trusted Host caller.
    pub fn accept_offer(
        host: HostBinding,
        connection_id: Uuid,
        sdp: &str,
        local_candidate: Candidate,
        now: Instant,
    ) -> Result<(Self, String), HostWebRtcError> {
        Self::accept_offer_at(host, connection_id, sdp, vec![local_candidate], now)
    }

    /// [`Self::accept_offer`] reachable at several addresses. The answer
    /// carries them all, so no candidate has to follow it.
    pub fn accept_offer_at(
        host: HostBinding,
        connection_id: Uuid,
        sdp: &str,
        local_candidates: Vec<Candidate>,
        now: Instant,
    ) -> Result<(Self, String), HostWebRtcError> {
        if local_candidates.is_empty() {
            return Err(HostWebRtcError::Candidate);
        }
        if connection_id.is_nil() {
            return Err(HostWebRtcError::ConnectionId);
        }
        let (offer, offered) = described(sdp).ok_or(HostWebRtcError::Offer)?;
        let mut rtc = reachable_at(local_candidates, now);
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|_| HostWebRtcError::Offer)?;
        Ok((
            Self::new(rtc, host, connection_id, offered, now),
            answer.to_sdp_string(),
        ))
    }

    /// Ask for a connection, instead of accepting one. Its one channel is this
    /// side's.
    pub fn call(
        host: HostBinding,
        connection_id: Uuid,
        local_candidates: Vec<Candidate>,
        now: Instant,
    ) -> Result<(Calling, String), HostWebRtcError> {
        if local_candidates.is_empty() {
            return Err(HostWebRtcError::Candidate);
        }
        if connection_id.is_nil() {
            return Err(HostWebRtcError::ConnectionId);
        }
        let mut rtc = reachable_at(local_candidates, now);
        let mut changes = rtc.sdp_api();
        // Reliable and ordered.
        changes.add_channel("gwt".into());
        let (offer, pending) = changes.apply().ok_or(HostWebRtcError::Offer)?;
        let calling = Calling {
            rtc,
            pending,
            host,
            connection_id,
        };
        Ok((calling, offer.to_sdp_string()))
    }

    fn new(
        rtc: Rtc,
        host: HostBinding,
        connection_id: Uuid,
        offered: Described,
        now: Instant,
    ) -> Self {
        Self {
            rtc,
            host,
            connection_id,
            offered_fingerprint: offered.fingerprint,
            offered_mid: offered.mid,
            remote_candidates: offered.candidates,
            unstarted: Some(now),
            dtls_connected: false,
            fell_silent: false,
            hung_up: false,
            channel_id: None,
        }
    }

    /// Add one candidate the browser trickled after its offer. Only the
    /// offered media line may be named. The limit includes candidates in
    /// the offer. A rejection leaves the peer unchanged so the browser can
    /// keep sending candidates after an unsupported one, such as mDNS.
    pub fn add_remote_candidate(
        &mut self,
        candidate: &str,
        sdp_mid: Option<&str>,
        sdp_m_line_index: Option<u16>,
    ) -> Result<(), HostWebRtcError> {
        if !self.rtc.is_alive()
            || self.remote_candidates >= MAX_CANDIDATES
            || sdp_mid.is_some_and(|mid| mid != self.offered_mid)
            || sdp_m_line_index.is_some_and(|index| index != 0)
        {
            return Err(HostWebRtcError::Candidate);
        }
        let candidate =
            Candidate::from_sdp_string(candidate).map_err(|_| HostWebRtcError::Candidate)?;
        self.remote_candidates += 1;
        self.rtc.add_remote_candidate(candidate);
        Ok(())
    }

    /// A datagram that is not the phone's changes nothing.
    pub fn handle_input(&mut self, input: Input<'_>) -> Result<(), HostWebRtcError> {
        if !self.rtc.accepts(&input) {
            return Ok(());
        }
        self.rtc.handle_input(input).map_err(|_| {
            self.close();
            HostWebRtcError::Transport
        })
    }

    /// The next thing to do. str0m sends no check before it is told the time,
    /// so the first poll tells it. Behind most routers this PC hears a phone
    /// only after it sent to that phone itself.
    pub fn poll_output(&mut self) -> Result<Output, HostWebRtcError> {
        let mut output = self.poll()?;
        if matches!(output, Output::Timeout(_)) {
            if let Some(now) = self.unstarted.take() {
                self.handle_input(Input::Timeout(now))?;
                output = self.poll()?;
            }
        }
        match &output {
            // Closing here would keep what is still to be told from leaving.
            Output::Event(_) if self.hung_up => {}
            Output::Event(Event::Connected) => self.dtls_connected = true,
            Output::Event(Event::ChannelOpen(id, _)) => {
                if self.channel_id.is_some()
                    || self.peer_binding().is_none()
                    || !self.rtc.channel(*id).is_some_and(|channel| {
                        channel.config().is_some_and(|config| {
                            config.ordered && config.reliability == Reliability::Reliable
                        })
                    })
                {
                    self.close();
                    return Err(HostWebRtcError::Channel);
                }
                self.channel_id = Some(*id);
            }
            Output::Event(Event::ChannelData(data)) if self.channel_id != Some(data.id) => {
                self.close();
                return Err(HostWebRtcError::Channel);
            }
            Output::Event(Event::ChannelClose(id)) if self.channel_id == Some(*id) => self.close(),
            Output::Event(Event::Closed) => self.close(),
            // Until the phone was there once, no answer only means that it is
            // late: the caller's own deadline decides.
            Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected))
                if self.dtls_connected =>
            {
                self.close();
                self.fell_silent = true;
            }
            _ => {}
        }
        Ok(output)
    }

    fn poll(&mut self) -> Result<Output, HostWebRtcError> {
        self.rtc.poll_output().map_err(|_| {
            self.close();
            HostWebRtcError::Transport
        })
    }

    /// False once the connection closed or failed.
    pub fn is_alive(&self) -> bool {
        self.rtc.is_alive()
    }

    pub fn peer_binding(&mut self) -> Option<PeerBinding> {
        if self.hung_up || !self.dtls_connected || !self.rtc.is_alive() {
            return None;
        }
        let dtls = self.rtc.direct_api();
        // str0m records the certificate digest while verifying it. Require a
        // successful connection event and exact agreement with the offer.
        let remote = dtls.remote_dtls_fingerprint()?;
        if remote != &self.offered_fingerprint {
            return None;
        }
        PeerBinding::new(
            self.host.clone(),
            self.connection_id,
            sha256_fingerprint(dtls.local_dtls_fingerprint())?,
            sha256_fingerprint(remote)?,
        )
        .ok()
    }

    /// Try once to enqueue a text frame on the verified, open channel.
    /// Insufficient SCTP buffer space returns `Ok(false)` without accepting the frame.
    /// The caller must hold the live authorization fence for the frame. After a
    /// channel that failed, only the goodbye still leaves.
    pub fn try_send_text(&mut self, frame: &str) -> Result<bool, HostWebRtcError> {
        if frame.len() > MAX_FRAME_BYTES {
            return Err(HostWebRtcError::TooLarge);
        }
        let id = self.channel_id.ok_or(HostWebRtcError::Channel)?;
        let Some(mut channel) = self.rtc.channel(id) else {
            self.hang_up();
            return Err(HostWebRtcError::Channel);
        };
        channel.write(false, frame.as_bytes()).map_err(|_| {
            self.hang_up();
            HostWebRtcError::Transport
        })
    }

    /// The phone stopped answering, without ending the connection itself.
    pub fn fell_silent(&self) -> bool {
        self.fell_silent
    }

    /// Tell the phone that the PC ends the connection, and take nothing from it
    /// any more. The words leave with the next polls: poll until the connection
    /// is no longer alive.
    pub fn hang_up(&mut self) {
        self.hung_up = true;
        self.channel_id = None;
        if self.rtc.close().is_err() {
            self.close();
        }
    }

    pub fn close(&mut self) {
        self.dtls_connected = false;
        self.channel_id = None;
        self.rtc.disconnect();
    }
}

/// A call that has no answer yet.
pub struct Calling {
    rtc: Rtc,
    pending: SdpPendingOffer,
    host: HostBinding,
    connection_id: Uuid,
}

impl Calling {
    /// Go on with the answer, held to the same rules as an offer.
    pub fn answered(mut self, sdp: &str, now: Instant) -> Result<HostWebRtcPeer, HostWebRtcError> {
        let (_, answered) = described(sdp).ok_or(HostWebRtcError::Offer)?;
        let answer = SdpAnswer::from_sdp_string(sdp).map_err(|_| HostWebRtcError::Offer)?;
        self.rtc
            .sdp_api()
            .accept_answer(self.pending, answer)
            .map_err(|_| HostWebRtcError::Offer)?;
        Ok(HostWebRtcPeer::new(
            self.rtc,
            self.host,
            self.connection_id,
            answered,
            now,
        ))
    }
}

fn reachable_at(local_candidates: Vec<Candidate>, now: Instant) -> Rtc {
    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(crypto::from_feature_flags()))
        .set_sctp_max_message_size(MAX_FRAME_BYTES as u32)
        .build(now);
    for candidate in local_candidates {
        // None means that an equal candidate was already added.
        rtc.add_local_candidate(candidate);
    }
    rtc
}

/// What the other side said of itself.
struct Described {
    fingerprint: Fingerprint,
    mid: String,
    candidates: usize,
}

/// Read an offer of one data channel. An answer has the same form.
fn described(sdp: &str) -> Option<(SdpOffer, Described)> {
    if sdp.len() > MAX_PAYLOAD_BYTES || !has_one_data_channel(sdp) || !has_short_ice_names(sdp) {
        return None;
    }
    let offer = SdpOffer::from_sdp_string(sdp).ok()?;
    let [media] = offer.media_lines.as_slice() else {
        return None;
    };
    // Negotiation can read the media ID before str0m checks consistency.
    let candidates = offer
        .session
        .ice_candidates()
        .chain(media.ice_candidates())
        .take(MAX_CANDIDATES + 1)
        .count();
    if media.check_consistent().is_some() || candidates > MAX_CANDIDATES {
        return None;
    }
    let mid = media.mid().to_string();
    let fingerprint = media
        .fingerprint()
        .or_else(|| offer.session.fingerprint())
        .filter(|fingerprint| sha256_fingerprint(fingerprint).is_some())?;
    let described = Described {
        fingerprint,
        mid,
        candidates,
    };
    Some((offer, described))
}

/// Wherever the offer names itself: for all of it or for its one media.
fn has_short_ice_names(sdp: &str) -> bool {
    sdp.lines()
        .filter_map(|line| line.strip_prefix("a=ice-ufrag:"))
        .all(|name| name.len() <= MAX_ICE_NAME_BYTES)
}

// The SDP parser does not retain the application line's port or format and
// can ignore a non-SDP suffix. Check that envelope before negotiating.
fn has_one_data_channel(sdp: &str) -> bool {
    if sdp
        .lines()
        .any(|line| line.as_bytes().get(1) != Some(&b'='))
    {
        return false;
    }
    let mut media_lines = sdp.lines().filter_map(|line| line.strip_prefix("m="));
    let Some(media_line) = media_lines.next() else {
        return false;
    };
    let mut fields = media_line.split_ascii_whitespace();
    media_lines.next().is_none()
        && fields.next() == Some("application")
        && fields
            .next()
            .and_then(|port| port.parse::<u16>().ok())
            .is_some_and(|port| port != 0)
        && fields.next() == Some("UDP/DTLS/SCTP")
        && fields.next() == Some("webrtc-datachannel")
        && fields.next().is_none()
}

fn sha256_fingerprint(fingerprint: &Fingerprint) -> Option<[u8; 32]> {
    if fingerprint.hash_func != "sha-256" {
        return None;
    }
    fingerprint.bytes.as_slice().try_into().ok()
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, SocketAddr},
        time::{Duration, Instant},
    };

    use str0m::{
        change::SdpAnswer,
        channel::{ChannelConfig, Reliability},
        media::{Direction, MediaKind},
        net::{Receive, Transmit},
        Candidate, Event, IceConnectionState, Input, Output, Rtc,
    };
    use uuid::Uuid;

    use super::{HostWebRtcError, HostWebRtcPeer, MAX_CANDIDATES, MAX_FRAME_BYTES};
    use crate::mobile_connection::{HostBinding, PeerBinding};

    fn host_identity() -> HostBinding {
        HostBinding::new(
            "184abb7c-7a62-4699-a498-55a9562e6505",
            "https://example.test",
        )
        .unwrap()
    }

    fn candidate(port: u16) -> Candidate {
        Candidate::host(([127, 0, 0, 1], port).into(), "udp").unwrap()
    }

    fn receive(now: Instant, packet: &Transmit) -> Input<'_> {
        Input::Receive(
            now,
            Receive {
                proto: packet.proto,
                source: packet.source,
                destination: packet.destination,
                contents: (&packet.contents[..]).try_into().unwrap(),
            },
        )
    }

    // Drive both real protocol stacks directly. The timeout outputs supply a
    // simulated clock and packets cross without an OS socket.
    fn handshake(
        host: &mut HostWebRtcPeer,
        browser: &mut Rtc,
        now: Instant,
    ) -> Result<PeerBinding, HostWebRtcError> {
        Ok(try_handshake(host, browser, now)?.expect("the DTLS handshake did not finish"))
    }

    fn try_handshake(
        host: &mut HostWebRtcPeer,
        browser: &mut Rtc,
        now: Instant,
    ) -> Result<Option<PeerBinding>, HostWebRtcError> {
        drive_until(host, browser, now, |host, browser, _| {
            browser.direct_api().remote_dtls_fingerprint()?;
            host.peer_binding()
        })
    }

    fn drive_until<T>(
        host: &mut HostWebRtcPeer,
        browser: &mut Rtc,
        now: Instant,
        observe: impl FnMut(&mut HostWebRtcPeer, &mut Rtc, &Output) -> Option<T>,
    ) -> Result<Option<T>, HostWebRtcError> {
        drive_with_browser_events(host, browser, now, observe, |_| None)
    }

    fn drive_with_browser_events<T>(
        host: &mut HostWebRtcPeer,
        browser: &mut Rtc,
        mut now: Instant,
        mut observe: impl FnMut(&mut HostWebRtcPeer, &mut Rtc, &Output) -> Option<T>,
        mut observe_browser: impl FnMut(Event) -> Option<T>,
    ) -> Result<Option<T>, HostWebRtcError> {
        let observation_end = now + Duration::from_secs(5);
        // Initialize both ICE clocks before choosing the next deadline.
        host.handle_input(Input::Timeout(now))?;
        browser.handle_input(Input::Timeout(now)).unwrap();
        for _ in 0..4096 {
            let output = host.poll_output()?;
            if let Some(result) = observe(host, browser, &output) {
                return Ok(Some(result));
            }
            let host_deadline = match output {
                Output::Transmit(packet) => {
                    browser.handle_input(receive(now, &packet)).unwrap();
                    None
                }
                Output::Event(_) => None,
                Output::Timeout(deadline) => Some(deadline),
            };
            let browser_deadline = match browser.poll_output().unwrap() {
                Output::Transmit(packet) => {
                    host.handle_input(receive(now, &packet))?;
                    None
                }
                Output::Event(event) => {
                    if let Some(result) = observe_browser(event) {
                        return Ok(Some(result));
                    }
                    None
                }
                Output::Timeout(deadline) => Some(deadline),
            };
            if let (Some(host_deadline), Some(browser_deadline)) = (host_deadline, browser_deadline)
            {
                now = now.max(host_deadline.min(browser_deadline));
                if now > observation_end {
                    return Ok(None);
                }
                if host_deadline <= browser_deadline {
                    host.handle_input(Input::Timeout(now))?;
                } else {
                    browser.handle_input(Input::Timeout(now)).unwrap();
                }
            }
        }
        panic!("the RTC stacks did not reach the end of the observation window");
    }

    /// A home or office router: it lets a datagram in only from an address that
    /// something inside sent to, unless a person let the port through.
    struct Router {
        outside: IpAddr,
        /// Whether the port seen outside is the same towards every peer.
        keeps_port: bool,
        lets_in: bool,
        sent: Vec<(SocketAddr, SocketAddr)>,
    }

    impl Router {
        fn new(outside: [u8; 4], keeps_port: bool) -> Self {
            Self {
                outside: outside.into(),
                keeps_port,
                lets_in: false,
                sent: Vec::new(),
            }
        }

        /// The address `peer` sees for a datagram from `inside`.
        fn sends(&mut self, inside: SocketAddr, peer: SocketAddr) -> SocketAddr {
            let known = self.sent.iter().position(|(_, to)| *to == peer);
            let index = known.unwrap_or_else(|| {
                self.sent.push((inside, peer));
                self.sent.len() - 1
            });
            self.seen_as(index, inside)
        }

        fn seen_as(&self, index: usize, inside: SocketAddr) -> SocketAddr {
            let port = match self.keeps_port {
                true => inside.port(),
                false => 50_000 + index as u16,
            };
            SocketAddr::new(self.outside, port)
        }

        /// Where inside a datagram from `peer` arrives, if it may enter.
        fn receives(&self, peer: SocketAddr, to: SocketAddr) -> Option<SocketAddr> {
            let mut sent = self.sent.iter().enumerate();
            let answer = sent.find(|(index, (inside, sent_to))| {
                *sent_to == peer && to == self.seen_as(*index, *inside)
            });
            let own = SocketAddr::from(([10, 1, 0, 2], to.port()));
            answer
                .map(|(_, (inside, _))| *inside)
                .or((self.lets_in && to.ip() == self.outside).then_some(own))
        }
    }

    const PC: ([u8; 4], u16) = ([10, 1, 0, 2], 40001);
    const PHONE: ([u8; 4], u16) = ([10, 2, 0, 2], 40000);

    /// A PC and a browser behind their routers, each naming only the address
    /// seen from outside. A STUN server saw a port of its own on a router that
    /// changes it.
    fn behind(pc: &Router, phone: &Router, now: Instant) -> (HostWebRtcPeer, Rtc) {
        let named = |router: &Router, own: SocketAddr| {
            let port = if router.keeps_port {
                own.port()
            } else {
                49_999
            };
            let outside = SocketAddr::new(router.outside, port);
            Candidate::server_reflexive(outside, own, "udp").unwrap()
        };
        let mut browser = Rtc::new(now);
        browser.add_local_candidate(Candidate::host(PHONE.into(), "udp").unwrap());
        browser.add_local_candidate(named(phone, PHONE.into()));
        let mut changes = browser.sdp_api();
        changes.add_channel("gwt".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        // The browser hides its own address behind a name; see handshake.rs.
        let offer: String = offer
            .to_sdp_string()
            .split_inclusive("\r\n")
            .filter(|line| !line.contains("typ host"))
            .collect();
        let own = Candidate::host(PC.into(), "udp").unwrap();
        let candidates = vec![own, named(pc, PC.into())];
        let (host, answer) = HostWebRtcPeer::accept_offer_at(
            host_identity(),
            Uuid::new_v4(),
            &offer,
            candidates,
            now,
        )
        .unwrap();
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        browser.sdp_api().accept_answer(pending, answer).unwrap();
        (host, browser)
    }

    /// Run both real protocol stacks through the routers on a simulated clock,
    /// as gwt and a browser do: the PC only polls and waits, for 30 seconds,
    /// and the browser starts later, when it read the answer.
    fn connects(pc: Router, phone: Router) -> bool {
        connects_with_a_phone_after(Duration::from_secs(1), pc, phone)
    }

    fn connects_with_a_phone_after(late: Duration, mut pc: Router, mut phone: Router) -> bool {
        let start = Instant::now();
        let (mut host, mut browser) = behind(&pc, &phone, start);
        let reads_answer = start + late;
        let (mut now, mut begun) = (start, false);
        let mut open = [false, false];
        while now < start + Duration::from_secs(30) {
            let mut host_next = None;
            let mut browser_next = (!begun).then_some(reads_answer);
            // Each packet is delivered at once; the receiver is polled before
            // it gets another.
            while host_next.is_none() || browser_next.is_none() {
                if host_next.is_none() {
                    match host.poll_output() {
                        Ok(Output::Transmit(mut packet)) => {
                            packet.source = pc.sends(PC.into(), packet.destination);
                            let arrives = phone.receives(packet.source, packet.destination);
                            if let (true, Some(inside)) = (begun, arrives) {
                                packet.destination = inside;
                                browser.handle_input(receive(now, &packet)).unwrap();
                                browser_next = None;
                            }
                        }
                        Ok(Output::Timeout(next)) => host_next = Some(next),
                        Ok(Output::Event(event)) => {
                            open[0] |= matches!(event, Event::ChannelOpen(..))
                        }
                        Err(_) => return false,
                    }
                } else {
                    // The browser gives up too when nothing reaches it.
                    let Ok(output) = browser.poll_output() else {
                        return false;
                    };
                    match output {
                        Output::Transmit(mut packet) => {
                            packet.source = phone.sends(PHONE.into(), packet.destination);
                            let arrives = pc.receives(packet.source, packet.destination);
                            if let Some(inside) = arrives {
                                packet.destination = inside;
                                host.handle_input(receive(now, &packet)).unwrap();
                                host_next = None;
                            }
                        }
                        Output::Timeout(next) => browser_next = Some(next),
                        Output::Event(event) => open[1] |= matches!(event, Event::ChannelOpen(..)),
                    }
                }
            }
            if open == [true, true] {
                return true;
            }
            let (host_next, browser_next) = (host_next.unwrap(), browser_next.unwrap());
            now = now.max(host_next.min(browser_next));
            if host_next <= now {
                let _ = host.handle_input(Input::Timeout(now));
            }
            if browser_next <= now {
                begun = true;
                if browser.handle_input(Input::Timeout(now)).is_err() {
                    return false;
                }
            }
        }
        false
    }

    #[test]
    fn two_routers_that_let_in_only_answers_still_connect_directly() {
        let (office, home) = ([203, 0, 113, 2], [198, 51, 100, 2]);
        assert!(connects(Router::new(office, true), Router::new(home, true)));
    }

    #[test]
    fn a_router_with_a_port_per_peer_needs_the_pcs_port_let_through() {
        let (office, home) = ([203, 0, 113, 2], [198, 51, 100, 2]);
        for (pc_keeps, phone_keeps) in [(true, false), (false, true), (false, false)] {
            let pc = Router::new(office, pc_keeps);
            assert!(!connects(pc, Router::new(home, phone_keeps)));
        }
        let pc = Router {
            lets_in: true,
            ..Router::new(office, true)
        };
        assert!(connects(pc, Router::new(home, false)));
    }

    #[test]
    fn a_silent_phone_gets_a_few_checks_at_its_own_address_and_no_more() {
        let start = Instant::now();
        let pc = Router::new([203, 0, 113, 2], true);
        let phone = Router::new([198, 51, 100, 2], true);
        let (mut host, _) = behind(&pc, &phone, start);
        let (mut now, mut checks, mut last) = (start, 0, start);
        while host.is_alive() && now < start + Duration::from_secs(60) {
            match host.poll_output().unwrap() {
                Output::Transmit(packet) => {
                    assert_eq!(packet.destination, ([198, 51, 100, 2], 40000).into());
                    (checks, last) = (checks + 1, now);
                }
                Output::Timeout(next) => {
                    now = now.max(next);
                    host.handle_input(Input::Timeout(now)).unwrap();
                }
                Output::Event(_) => {}
            }
        }
        assert!((1..=10).contains(&checks), "{checks} checks");
        assert!(last <= start + Duration::from_secs(22));
        assert!(host.is_alive(), "a late phone still gets in");
    }

    #[test]
    fn a_phone_that_reads_the_answer_late_still_gets_in_by_a_port_let_through() {
        for late in [19, 25, 29] {
            let pc = Router {
                lets_in: true,
                ..Router::new([203, 0, 113, 2], true)
            };
            let phone = Router::new([198, 51, 100, 2], true);
            let late = Duration::from_secs(late);
            assert!(connects_with_a_phone_after(late, pc, phone), "{late:?}");
        }
    }

    #[test]
    fn admits_one_reliable_ordered_channel_and_retires_the_peer_on_close() {
        assert_eq!(
            observe_channels(&[ChannelConfig::default()]),
            (1, Ok(Some(())), false)
        );
    }

    #[test]
    fn rejects_unordered_partially_reliable_and_additional_channels() {
        for (configs, expected_opens) in [
            (
                vec![ChannelConfig {
                    ordered: false,
                    ..ChannelConfig::default()
                }],
                0,
            ),
            (
                vec![ChannelConfig {
                    reliability: Reliability::MaxRetransmits { retransmits: 1 },
                    ..ChannelConfig::default()
                }],
                0,
            ),
            (vec![ChannelConfig::default(); 2], 1),
        ] {
            let (opens, outcome, still_bound) = observe_channels(&configs);
            assert_eq!(opens, expected_opens);
            assert_eq!(outcome, Err(HostWebRtcError::Channel));
            assert!(!still_bound);
        }
    }

    fn observe_channels(
        configs: &[ChannelConfig],
    ) -> (usize, Result<Option<()>, HostWebRtcError>, bool) {
        let now = Instant::now();
        let mut browser = Rtc::new(now);
        browser.add_local_candidate(candidate(40000)).unwrap();
        let mut changes = browser.sdp_api();
        let mut first_browser_channel = None;
        for (index, config) in configs.iter().cloned().enumerate() {
            let channel = changes.add_channel_with_config(ChannelConfig {
                label: format!("mobile-{index}"),
                ..config
            });
            first_browser_channel.get_or_insert(channel);
        }
        let (offer, pending) = changes.apply().unwrap();
        let (mut host, answer) = HostWebRtcPeer::accept_offer(
            host_identity(),
            Uuid::new_v4(),
            &offer.to_sdp_string(),
            candidate(40001),
            now,
        )
        .unwrap();
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        browser.sdp_api().accept_answer(pending, answer).unwrap();

        let mut opens = 0;
        let mut close_requested = false;
        let outcome = drive_until(&mut host, &mut browser, now, |host, browser, output| {
            if matches!(output, Output::Event(Event::ChannelOpen(_, _))) {
                assert!(host.peer_binding().is_some());
                opens += 1;
            }
            if configs.len() == 1 && opens == 1 && !close_requested {
                let channel = first_browser_channel.unwrap();
                if browser.channel(channel).is_some() {
                    browser.direct_api().close_data_channel(channel);
                    close_requested = true;
                }
            }
            matches!(output, Output::Event(Event::ChannelClose(_))).then_some(())
        });
        (opens, outcome, host.peer_binding().is_some())
    }

    #[test]
    fn delivers_a_frame_at_the_limit_and_retires_a_peer_that_exceeds_it() {
        for heed_host_limit in [true, false] {
            assert_eq!(
                send_frame(MAX_FRAME_BYTES, heed_host_limit),
                (Ok(Some(MAX_FRAME_BYTES)), true)
            );
        }
        // The SCTP stack drops the oversized frame and ends the association.
        assert_eq!(send_frame(MAX_FRAME_BYTES + 1, false), (Ok(None), false));
    }

    #[test]
    fn sends_only_bounded_text_on_the_admitted_channel_and_reports_backpressure() {
        let now = Instant::now();
        let (mut browser, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        let mut frame = "é".repeat(MAX_FRAME_BYTES / 2);
        frame.push('x');
        assert_eq!(host.try_send_text("early"), Err(HostWebRtcError::Channel));

        let received = drive_with_browser_events(
            &mut host,
            &mut browser,
            now,
            |host, _, output| {
                if matches!(output, Output::Event(Event::ChannelOpen(_, _))) {
                    assert_eq!(host.try_send_text(&frame), Err(HostWebRtcError::TooLarge));
                    let exact = &frame[..MAX_FRAME_BYTES];
                    assert_eq!(host.try_send_text(exact), Ok(true));
                    // With no packet pumping inside this callback, SCTP must
                    // report its full buffer without accepting another frame.
                    assert!((0..64).any(|_| !host.try_send_text(exact).unwrap()));
                    assert_eq!(host.try_send_text(exact), Ok(false));
                    // mobile-remote-access FR-062: the word is still owed then.
                    while host.try_send_text("x").unwrap() {}
                    let mut owed = Some(7);
                    crate::mobile_transport::say_here(host, &mut owed, 0).unwrap();
                    assert_eq!(owed, Some(7), "it waits for room");
                }
                None
            },
            |event| match event {
                Event::ChannelData(data) => Some(data),
                _ => None,
            },
        )
        .unwrap()
        .expect("the browser should receive a text frame");
        assert!(!received.binary);
        assert_eq!(received.data, &frame.as_bytes()[..MAX_FRAME_BYTES]);

        host.close();
        assert_eq!(host.try_send_text("late"), Err(HostWebRtcError::Channel));
    }

    // mobile-remote-access FR-024
    #[test]
    fn a_channel_that_failed_lets_only_the_goodbye_out() {
        let now = Instant::now();
        let (mut browser, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        let told = drive_with_browser_events(
            &mut host,
            &mut browser,
            now,
            |host, _, output| {
                if let Output::Event(Event::ChannelOpen(id, _)) = output {
                    assert_eq!(host.try_send_text("before"), Ok(true));
                    host.rtc.direct_api().close_data_channel(*id);
                    assert_eq!(host.try_send_text("lost"), Err(HostWebRtcError::Transport));
                    assert!(host.is_alive(), "the goodbye still has to leave");
                    assert_eq!(host.peer_binding(), None, "nobody is let in any more");
                    assert_eq!(host.try_send_text("late"), Err(HostWebRtcError::Channel));
                }
                None
            },
            |event| match event {
                Event::ChannelData(data) => {
                    assert_ne!(data.data, b"late");
                    None
                }
                Event::Closed => Some(()),
                _ => None,
            },
        )
        .unwrap();
        assert_eq!(told, Some(()), "the phone only heard a silence");
    }

    #[test]
    fn sends_frames_only_while_the_read_scope_is_current() {
        use std::{
            cell::Cell,
            sync::{Arc, RwLock},
        };

        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use gwt_core::repo_hash::ProjectKey;
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };

        use crate::{
            mobile_connection::{AuthorizationError, MobileAuthorization, MobileConnection},
            mobile_transport::{
                MobileReadDelivery, MobileReadError, MobileSnapshotDelivery, MobileSnapshotError,
                SnapshotSendError,
            },
            pane_runtime::OUTPUT_BATCH_MAX_BYTES,
            persistence::{default_workspace_state, ProjectKind},
            project_transport::{ClientHub, ClientScope},
            protocol::{BackendEvent, ProjectTabView, WorkspaceView},
        };

        const NOW: u64 = 1_000_000;
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let tab = ProjectTabView {
            id: "tab-1".into(),
            project_key: project.to_string(),
            title: "Project".repeat(2_000),
            project_root: "/project".into(),
            place_names: Vec::new(),
            project_scope: project.to_string(),
            kind: ProjectKind::Git,
            workspace: WorkspaceView {
                windows: default_workspace_state().windows,
                work_items: Vec::new(),
                launches: Vec::new(),
                not_resumed: Vec::new(),
            },
            running_agent_count: 0,
            running_agents: Vec::new(),
            execution: None,
        };
        let allows_pane = |id: &str| id == "claude-1";
        let snapshot = MobileSnapshotDelivery::new(
            "1.0.0",
            &tab,
            "snapshot-1",
            &project,
            &project,
            allows_pane,
        )
        .unwrap();
        assert_eq!(snapshot.frame_count(), 2);
        let terminal_event = BackendEvent::TerminalSnapshot {
            id: "claude-1".into(),
            data_base64: STANDARD.encode(vec![b'a'; 10_000]),
        };
        let terminal_snapshot = MobileSnapshotDelivery::from_terminal_snapshot(
            &terminal_event,
            "terminal-1",
            &project,
            &project,
            allows_pane,
        )
        .unwrap();
        assert_eq!(terminal_snapshot.frame_count(), 2);
        let foreign_project = ProjectKey::parse("fedcba9876543210").unwrap();
        assert!(matches!(
            MobileSnapshotDelivery::from_terminal_snapshot(
                &terminal_event,
                "terminal-1",
                &project,
                &foreign_project,
                allows_pane,
            ),
            Err(MobileSnapshotError::NotAllowed)
        ));
        assert!(matches!(
            MobileSnapshotDelivery::from_terminal_snapshot(
                &terminal_event,
                "terminal-1",
                &project,
                &project,
                |_| false,
            ),
            Err(MobileSnapshotError::NotAllowed)
        ));
        assert!(matches!(
            MobileSnapshotDelivery::from_terminal_snapshot(
                &BackendEvent::TerminalOutput {
                    id: "claude-1".into(),
                    data_base64: "YQ==".into(),
                },
                "terminal-1",
                &project,
                &project,
                allows_pane,
            ),
            Err(MobileSnapshotError::NotAllowed)
        ));

        let output_bytes: Vec<_> = (0..OUTPUT_BATCH_MAX_BYTES)
            .map(|index| (index ^ (index >> 8)) as u8)
            .collect();
        let output_event = BackendEvent::TerminalOutput {
            id: "claude-1".into(),
            data_base64: STANDARD.encode(&output_bytes),
        };
        let prepare_output = |event, source, allows: fn(&str) -> bool| {
            MobileReadDelivery::from_terminal_output(event, &project, source, allows)
        };
        let output = prepare_output(&output_event, &project, allows_pane).unwrap();
        assert!(output.frame_count() > 1);
        assert!(matches!(
            prepare_output(&output_event, &foreign_project, allows_pane),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(matches!(
            prepare_output(&output_event, &project, |_| false),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(matches!(
            prepare_output(&terminal_event, &project, allows_pane),
            Err(MobileReadError::NotAllowed)
        ));
        let oversized_output = BackendEvent::TerminalOutput {
            id: "claude-1".into(),
            data_base64: STANDARD.encode(vec![0; OUTPUT_BATCH_MAX_BYTES + 1]),
        };
        assert!(matches!(
            prepare_output(&oversized_output, &project, allows_pane),
            Err(MobileReadError::TooLarge)
        ));

        let preview_event = BackendEvent::TerminalPreview {
            id: "claude-1".into(),
            text: "端末\nready".into(),
        };
        let prepare_preview = |event, source, allows: fn(&str) -> bool| {
            MobileReadDelivery::from_terminal_preview(event, &project, source, allows)
        };
        let preview = prepare_preview(&preview_event, &project, allows_pane).unwrap();
        assert_eq!(preview.frame_count(), 1);
        assert!(matches!(
            prepare_preview(&preview_event, &foreign_project, allows_pane),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(matches!(
            prepare_preview(&preview_event, &project, |_| false),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(matches!(
            prepare_preview(&output_event, &project, allows_pane),
            Err(MobileReadError::NotAllowed)
        ));
        let oversized_preview = BackendEvent::TerminalPreview {
            id: "claude-1".into(),
            text: "\\".repeat(MAX_FRAME_BYTES / 2),
        };
        assert!(matches!(
            prepare_preview(&oversized_preview, &project, allows_pane),
            Err(MobileReadError::TooLarge)
        ));

        let clients = ClientHub::default();
        clients.register_scoped("phone".into(), ClientScope::Project(project.clone()));
        let client = clients.capture_project_binding("phone").unwrap();
        clients.register_scoped("closed".into(), ClientScope::Project(project.clone()));
        let closed_client = clients.capture_project_binding("closed").unwrap();
        clients.unregister("closed");

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut authorization =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &host_identity())
                .unwrap();
        authorization.enable();
        let pending = authorization
            .request_pairing("Phone", key.public_key().as_ref(), project.clone(), NOW)
            .unwrap();
        let device = authorization.approve(&pending.id, NOW).unwrap();
        let authorization = Arc::new(RwLock::new(authorization));
        let authenticate = |peer: &PeerBinding, connection_id| {
            let session = {
                let mut auth = authorization.write().unwrap();
                auth.claim_reconnect(device.id(), connection_id, NOW)
                    .unwrap();
                let challenge = auth
                    .challenge_peer_bound(device.id(), &project, peer, NOW)
                    .unwrap();
                let proof = key.sign(&rng, &challenge.signing_payload).unwrap();
                auth.authenticate_peer_bound(&challenge.id, peer, proof.as_ref(), NOW)
                    .unwrap()
            };
            MobileConnection::new(authorization.clone(), session)
        };

        let now = Instant::now();
        let (mut browser, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        let mut received = Vec::new();
        drive_with_browser_events::<()>(
            &mut host,
            &mut browser,
            now,
            |host, _, host_output| {
                if matches!(host_output, Output::Event(Event::ChannelOpen(_, _))) {
                    let peer = host.peer_binding().unwrap();
                    let connection = authenticate(&peer, host.connection_id);
                    let foreign_id = Uuid::new_v4();
                    let foreign_peer =
                        PeerBinding::new(host_identity(), foreign_id, [1; 32], [2; 32]).unwrap();
                    let foreign_connection = authenticate(&foreign_peer, foreign_id);
                    let pane_allowed = Cell::new(true);
                    let mut send_terminal = |index| {
                        terminal_snapshot.try_send_frame(
                            index,
                            host,
                            &connection,
                            &client,
                            || NOW,
                            |id| pane_allowed.get() && allows_pane(id),
                        )
                    };
                    assert_eq!(send_terminal(0), Ok(true));
                    pane_allowed.set(false);
                    assert_eq!(send_terminal(1), Err(SnapshotSendError::Scope));
                    pane_allowed.set(true);
                    assert_eq!(send_terminal(1), Ok(true));

                    let mut send_output = |index| {
                        output.try_send_frame(
                            index,
                            host,
                            &connection,
                            &client,
                            || NOW,
                            |id| pane_allowed.get() && allows_pane(id),
                        )
                    };
                    assert_eq!(send_output(0), Ok(true));
                    pane_allowed.set(false);
                    assert_eq!(send_output(1), Err(SnapshotSendError::Scope));
                    pane_allowed.set(true);
                    for index in 1..output.frame_count() {
                        assert_eq!(send_output(index), Ok(true));
                    }

                    let mut send_preview = || {
                        preview.try_send_frame(
                            0,
                            host,
                            &connection,
                            &client,
                            || NOW,
                            |id| pane_allowed.get() && allows_pane(id),
                        )
                    };
                    pane_allowed.set(false);
                    assert_eq!(send_preview(), Err(SnapshotSendError::Scope));
                    pane_allowed.set(true);
                    assert_eq!(send_preview(), Ok(true));

                    pane_allowed.set(false);
                    let mut send = |index, connection: &MobileConnection, client| {
                        snapshot.try_send_frame(
                            index,
                            host,
                            connection,
                            client,
                            || NOW,
                            |id| {
                                assert!(authorization.try_write().is_err());
                                pane_allowed.get() && allows_pane(id)
                            },
                        )
                    };
                    assert_eq!(send(0, &connection, &client), Err(SnapshotSendError::Scope));
                    pane_allowed.set(true);
                    assert_eq!(
                        send(0, &foreign_connection, &client),
                        Err(SnapshotSendError::Authorization(
                            AuthorizationError::WrongPeer
                        ))
                    );
                    assert_eq!(
                        send(0, &connection, &closed_client),
                        Err(SnapshotSendError::Scope)
                    );
                    assert_eq!(send(0, &connection, &client), Ok(true));
                    authorization.write().unwrap().revoke(device.id()).unwrap();
                    assert_eq!(
                        send(1, &connection, &client),
                        Err(SnapshotSendError::Authorization(
                            AuthorizationError::Revoked
                        ))
                    );
                }
                None
            },
            |event| {
                if let Event::ChannelData(data) = event {
                    assert!(!data.binary);
                    assert!(data.data.len() <= MAX_FRAME_BYTES);
                    received.push(serde_json::from_slice::<serde_json::Value>(&data.data).unwrap());
                }
                None
            },
        )
        .unwrap();
        assert_eq!(received.len(), 4 + output.frame_count());
        let mut terminal_bytes = Vec::new();
        for (index, frame) in received[..2].iter().enumerate() {
            assert_eq!(frame["type"], "snapshot_chunk");
            assert_eq!(frame["snapshot_id"], "terminal-1");
            assert_eq!(frame["index"], index);
            assert_eq!(frame["count"], 2);
            STANDARD
                .decode_vec(frame["data_base64"].as_str().unwrap(), &mut terminal_bytes)
                .unwrap();
        }
        assert_eq!(terminal_bytes, serde_json::to_vec(&terminal_event).unwrap());
        let (workspace_frame, terminal_frames) = received[2..].split_last().unwrap();
        let (preview_frame, output_frames) = terminal_frames.split_last().unwrap();
        assert_eq!(*preview_frame, serde_json::to_value(preview_event).unwrap());
        assert_eq!(workspace_frame["type"], "snapshot_chunk");
        assert_eq!(workspace_frame["snapshot_id"], "snapshot-1");
        assert_eq!(workspace_frame["index"], 0);
        assert_eq!(workspace_frame["count"], 2);
        let mut restored_output = Vec::new();
        for frame in output_frames {
            assert_eq!(frame["kind"], "terminal_output");
            assert_eq!(frame["id"], "claude-1");
            STANDARD
                .decode_vec(frame["data_base64"].as_str().unwrap(), &mut restored_output)
                .unwrap();
        }
        assert_eq!(restored_output, output_bytes);
    }

    #[test]
    fn pumps_queued_terminal_events_in_order_and_resumes_after_backpressure() {
        use std::{
            cell::Cell,
            sync::{Arc, RwLock},
        };

        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use gwt_core::repo_hash::ProjectKey;
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };
        use serde_json::Value;

        use crate::{
            mobile_connection::{AuthorizationError, MobileAuthorization, MobileConnection},
            mobile_transport::{MobileReadPump, MobileReadPumpStatus, MobileReadSendError},
            pane_runtime::OUTPUT_BATCH_MAX_BYTES,
            project_transport::{ClientHub, ClientScope, OutboundEvent},
            protocol::BackendEvent,
        };

        const NOW: u64 = 1_000_000;
        const PANE: &str = "claude-1";
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let hub = ClientHub::default();
        let queue = hub.register_scoped("phone".into(), ClientScope::Project(project.clone()));
        let client = hub.capture_project_binding("phone").unwrap();
        let pane_allowed = Cell::new(true);
        let allows_pane = |id: &str| pane_allowed.get() && id == PANE;

        let bytes = |seed: usize, len: usize| -> Vec<u8> {
            (0..len)
                .map(|index| (index ^ seed ^ (index >> 7)) as u8)
                .collect()
        };
        let output = |data: &[u8]| {
            OutboundEvent::project(
                project.clone(),
                BackendEvent::TerminalOutput {
                    id: PANE.into(),
                    data_base64: STANDARD.encode(data),
                },
            )
        };
        let preview = |id: &str, text: &str| BackendEvent::TerminalPreview {
            id: id.into(),
            text: text.into(),
        };
        let first_output = bytes(1, OUTPUT_BATCH_MAX_BYTES);
        let second_output = bytes(2, OUTPUT_BATCH_MAX_BYTES);
        let terminal_snapshot = BackendEvent::TerminalSnapshot {
            id: PANE.into(),
            data_base64: STANDARD.encode(bytes(3, 10_000)),
        };
        // Together these exceed the 128 KiB SCTP send buffer.
        hub.dispatch(vec![
            output(&first_output),
            OutboundEvent::reply(
                "phone",
                BackendEvent::TerminalOutput {
                    id: PANE.into(),
                    data_base64: STANDARD.encode(b"direct reply"),
                },
            ),
            OutboundEvent::project(project.clone(), terminal_snapshot.clone()),
            OutboundEvent::project(project.clone(), preview("other-pane", "hidden")),
            output(&second_output),
            OutboundEvent::project(project.clone(), preview(PANE, "phase-a")),
        ]);

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut authorization =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &host_identity())
                .unwrap();
        authorization.enable();
        let pending = authorization
            .request_pairing("Phone", key.public_key().as_ref(), project.clone(), NOW)
            .unwrap();
        let device = authorization.approve(&pending.id, NOW).unwrap();
        let authorization = Arc::new(RwLock::new(authorization));

        let now = Instant::now();
        let (mut browser, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        let mut connection = None;
        let mut pump = MobileReadPump::new(project.clone());
        let mut statuses = Vec::new();
        let mut phase = 0;
        let mut received = Vec::new();
        let mut cut_output = Vec::new();
        drive_with_browser_events::<()>(
            &mut host,
            &mut browser,
            now,
            |host, _, host_output| {
                if connection.is_none() {
                    if !matches!(host_output, Output::Event(Event::ChannelOpen(_, _))) {
                        return None;
                    }
                    let peer = host.peer_binding().unwrap();
                    let session = {
                        let mut auth = authorization.write().unwrap();
                        auth.claim_reconnect(device.id(), host.connection_id, NOW)
                            .unwrap();
                        let challenge = auth
                            .challenge_peer_bound(device.id(), &project, &peer, NOW)
                            .unwrap();
                        let proof = key.sign(&rng, &challenge.signing_payload).unwrap();
                        auth.authenticate_peer_bound(&challenge.id, &peer, proof.as_ref(), NOW)
                            .unwrap()
                    };
                    connection = Some(MobileConnection::new(authorization.clone(), session));
                }
                let connection = connection.as_ref().unwrap();
                let mut pump_once = |pump: &mut MobileReadPump| {
                    pump.pump(&queue, host, connection, &client, || NOW, allows_pane)
                };
                match phase {
                    // Phase A: every admitted event arrives in queue order.
                    0 => {
                        let status = pump_once(&mut pump).unwrap();
                        statuses.push(status);
                        if status == MobileReadPumpStatus::Idle {
                            assert!(statuses.contains(&MobileReadPumpStatus::Backpressure));
                            phase = 1;
                        }
                    }
                    // Start phase B with an empty send buffer so the first
                    // frames fit before backpressure.
                    1 => {
                        let channel = host.channel_id.unwrap();
                        if host.rtc.channel(channel).unwrap().buffered_amount() == 0 {
                            let (cut_first, cut_second) = (
                                bytes(4, OUTPUT_BATCH_MAX_BYTES),
                                bytes(5, OUTPUT_BATCH_MAX_BYTES),
                            );
                            hub.dispatch(vec![output(&cut_first), output(&cut_second)]);
                            cut_output = [cut_first, cut_second].concat();
                            hub.dispatch(vec![OutboundEvent::project(
                                project.clone(),
                                preview(PANE, "withdrawn"),
                            )]);
                            phase = 2;
                        }
                    }
                    // Phase B: withdrawing the pane discards the rest.
                    2 => {
                        if pump_once(&mut pump).unwrap() == MobileReadPumpStatus::Backpressure {
                            pane_allowed.set(false);
                            assert_eq!(pump_once(&mut pump), Ok(MobileReadPumpStatus::Idle));
                            pane_allowed.set(true);
                            hub.dispatch(vec![OutboundEvent::project(
                                project.clone(),
                                preview(PANE, "phase-b"),
                            )]);
                            phase = 3;
                        }
                    }
                    3 => {
                        if pump_once(&mut pump).unwrap() == MobileReadPumpStatus::Idle {
                            // Phase C: dropped output marks only admitted panes.
                            let flood = (0..300)
                                .map(|index| {
                                    let id = if index % 2 == 0 { PANE } else { "other-pane" };
                                    OutboundEvent::project(
                                        project.clone(),
                                        BackendEvent::TerminalOutput {
                                            id: id.into(),
                                            data_base64: STANDARD.encode(b"x"),
                                        },
                                    )
                                })
                                .collect();
                            hub.dispatch(flood);
                            phase = 4;
                        }
                    }
                    4 => {
                        let drained = pump_once(&mut pump).unwrap();
                        if drained == MobileReadPumpStatus::Idle {
                            assert_eq!(pump.take_repair_panes(), vec![PANE.to_string()]);
                            assert!(pump.take_repair_panes().is_empty());
                            // Phase D: a revoked device receives nothing.
                            authorization.write().unwrap().revoke(device.id()).unwrap();
                            hub.dispatch(vec![OutboundEvent::project(
                                project.clone(),
                                preview(PANE, "revoked"),
                            )]);
                            assert_eq!(
                                pump_once(&mut pump),
                                Err(MobileReadSendError::Authorization(
                                    AuthorizationError::Revoked
                                ))
                            );
                            hub.unregister("phone");
                            assert_eq!(pump_once(&mut pump), Ok(MobileReadPumpStatus::Closed));
                            phase = 5;
                        }
                    }
                    _ => {}
                }
                None
            },
            |event| {
                if let Event::ChannelData(data) = event {
                    assert!(!data.binary);
                    assert!(data.data.len() <= MAX_FRAME_BYTES);
                    received.push(serde_json::from_slice::<Value>(&data.data).unwrap());
                }
                None
            },
        )
        .unwrap();
        assert_eq!(phase, 5, "the pump did not reach the final phase");

        let mut frames = received.into_iter().peekable();
        let take_output = |frames: &mut std::iter::Peekable<std::vec::IntoIter<Value>>| {
            let mut restored = Vec::new();
            while let Some(frame) =
                frames.next_if(|frame: &Value| frame["kind"] == "terminal_output")
            {
                assert_eq!(frame["id"], PANE);
                STANDARD
                    .decode_vec(frame["data_base64"].as_str().unwrap(), &mut restored)
                    .unwrap();
            }
            restored
        };
        assert_eq!(take_output(&mut frames), first_output);
        let mut snapshot_bytes = Vec::new();
        let mut snapshot_id = None;
        while let Some(frame) = frames.next_if(|frame| frame["type"] == "snapshot_chunk") {
            let id = frame["snapshot_id"].as_str().unwrap().to_owned();
            assert_eq!(*snapshot_id.get_or_insert_with(|| id.clone()), id);
            STANDARD
                .decode_vec(frame["data_base64"].as_str().unwrap(), &mut snapshot_bytes)
                .unwrap();
        }
        assert_eq!(
            snapshot_bytes,
            serde_json::to_vec(&terminal_snapshot).unwrap()
        );
        assert_eq!(take_output(&mut frames), second_output);
        let preview_value = |text| serde_json::to_value(preview(PANE, text)).unwrap();
        assert_eq!(frames.next(), Some(preview_value("phase-a")));
        let cut = take_output(&mut frames);
        assert!(!cut.is_empty() && cut.len() < cut_output.len());
        assert!(cut_output.starts_with(&cut));
        assert_eq!(frames.next(), Some(preview_value("phase-b")));
        let flood: Vec<_> = frames.collect();
        assert!(!flood.is_empty());
        assert!(flood.iter().all(|frame| frame["kind"] == "terminal_output"
            && frame["id"] == PANE
            && frame["data_base64"] == "eA=="));
    }

    #[test]
    fn admits_received_commands_only_within_the_authorized_scope() {
        use std::{
            cell::Cell,
            sync::{Arc, RwLock},
        };

        use gwt_core::repo_hash::ProjectKey;
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };

        use crate::{
            mobile_connection::{AuthorizationError, MobileAuthorization, MobileConnection},
            mobile_transport::{admit_command, MobileCommandError, MobileInbound},
            project_transport::{ClientHub, ClientScope},
        };

        const NOW: u64 = 1_000_000;
        const PANE: &str = "claude-1";
        let input = |window: &str, sequence: &str| {
            format!(
                r#"{{"type":"terminal_input","window":"{window}","data":"ls\r","sequence":"{sequence}"}}"#
            )
        };
        // Sent in order; each is admitted as the Host receives it.
        let frames: Vec<(bool, String)> = vec![
            (false, input(PANE, "0")),
            (false, r#"{"type":"snapshot_resync"}"#.into()),
            (false, input("other-pane", "1")),
            (false, "{not json".into()),
            (
                false,
                r#"{"type":"pane_send_input","id":"claude-1","data":"x"}"#.into(),
            ),
            (true, input(PANE, "1")),
        ];

        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let hub = ClientHub::default();
        let _queue = hub.register_scoped("phone".into(), ClientScope::Project(project.clone()));
        let client = hub.capture_project_binding("phone").unwrap();
        let allows_pane = |id: &str| id == PANE;

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut authorization =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &host_identity())
                .unwrap();
        authorization.enable();
        let pending = authorization
            .request_pairing("Phone", key.public_key().as_ref(), project.clone(), NOW)
            .unwrap();
        let device = authorization.approve(&pending.id, NOW).unwrap();
        let authorization = Arc::new(RwLock::new(authorization));

        let now = Instant::now();
        let (mut browser, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        let browser_channel = Cell::new(None);
        let mut connection = None;
        let mut sent = false;
        let mut admitted = Vec::new();
        let finished = drive_with_browser_events(
            &mut host,
            &mut browser,
            now,
            |host, browser, host_output| {
                if connection.is_none() {
                    if !matches!(host_output, Output::Event(Event::ChannelOpen(_, _))) {
                        return None;
                    }
                    let peer = host.peer_binding().unwrap();
                    let session = {
                        let mut auth = authorization.write().unwrap();
                        auth.claim_reconnect(device.id(), host.connection_id, NOW)
                            .unwrap();
                        let challenge = auth
                            .challenge_peer_bound(device.id(), &project, &peer, NOW)
                            .unwrap();
                        let proof = key.sign(&rng, &challenge.signing_payload).unwrap();
                        auth.authenticate_peer_bound(&challenge.id, &peer, proof.as_ref(), NOW)
                            .unwrap()
                    };
                    connection = Some(Arc::new(MobileConnection::new(
                        authorization.clone(),
                        session,
                    )));
                }
                let connection = connection.as_ref().unwrap();
                if !sent {
                    if let Some(id) = browser_channel.get() {
                        let mut channel = browser.channel(id).unwrap();
                        for (binary, frame) in &frames {
                            assert!(channel.write(*binary, frame.as_bytes()).unwrap());
                        }
                        sent = true;
                    }
                }
                let Output::Event(Event::ChannelData(data)) = host_output else {
                    return None;
                };
                let admit = |host: &mut HostWebRtcPeer, frame: &[u8], binary: bool| {
                    admit_command(
                        frame,
                        binary,
                        host,
                        connection,
                        &client,
                        "phone",
                        &project,
                        || NOW,
                        allows_pane,
                    )
                };
                admitted.push(admit(host, &data.data, data.binary));
                if admitted.len() < frames.len() {
                    return None;
                }

                let valid = input(PANE, "1");
                // A live client binding is required.
                hub.unregister("phone");
                assert!(matches!(
                    admit(host, valid.as_bytes(), false),
                    Err(MobileCommandError::Scope)
                ));
                // A revoked device is refused before its scope is examined.
                authorization.write().unwrap().revoke(device.id()).unwrap();
                assert!(matches!(
                    admit(host, valid.as_bytes(), false),
                    Err(MobileCommandError::Authorization(
                        AuthorizationError::Revoked
                    ))
                ));
                host.close();
                assert!(matches!(
                    admit(host, valid.as_bytes(), false),
                    Err(MobileCommandError::Transport(HostWebRtcError::Channel))
                ));
                Some(())
            },
            |event| {
                if let Event::ChannelOpen(id, _) = event {
                    browser_channel.set(Some(id));
                }
                None
            },
        )
        .unwrap();
        assert_eq!(finished, Some(()), "the Host did not receive every frame");

        let mut admitted = admitted.into_iter();
        let Some(Ok(MobileInbound::TerminalInput(request))) = admitted.next() else {
            panic!("the authorized terminal input was not admitted");
        };
        assert_eq!(request.client_id(), "phone");
        assert_eq!(request.project(), &project);
        assert_eq!(request.window_id(), PANE);
        assert_eq!(request.data(), "ls\r");
        assert!(matches!(
            admitted.next(),
            Some(Ok(MobileInbound::SnapshotResync))
        ));
        assert!(matches!(
            admitted.next(),
            Some(Err(MobileCommandError::Scope))
        ));
        for _ in 0..3 {
            assert!(matches!(
                admitted.next(),
                Some(Err(MobileCommandError::Invalid(_)))
            ));
        }
        assert!(admitted.next().is_none());
    }

    /// Browser side of a real-socket session, driven by its own task.
    enum BrowserCommand {
        Write(String),
    }

    enum BrowserEvent {
        Open,
        Data(Vec<u8>),
        /// The Host said that it ended the connection.
        Closed,
    }

    async fn run_browser(
        mut rtc: Rtc,
        socket: tokio::net::UdpSocket,
        channel: str0m::channel::ChannelId,
        mut commands: tokio::sync::mpsc::UnboundedReceiver<BrowserCommand>,
        events: tokio::sync::mpsc::UnboundedSender<BrowserEvent>,
    ) {
        let local = socket.local_addr().unwrap();
        let mut buf = vec![0; 2048];
        // The Host's side can be open first. As the phone's page, this one sends
        // nothing before its own is: there is no channel yet to write to.
        let mut open = false;
        loop {
            let deadline = loop {
                match rtc.poll_output() {
                    Ok(Output::Transmit(packet)) => {
                        let _ = socket.send_to(&packet.contents, packet.destination).await;
                    }
                    Ok(Output::Timeout(deadline)) => break deadline,
                    Ok(Output::Event(Event::ChannelOpen(_, _))) => {
                        open = true;
                        let _ = events.send(BrowserEvent::Open);
                    }
                    Ok(Output::Event(Event::ChannelData(data))) => {
                        let _ = events.send(BrowserEvent::Data(data.data));
                    }
                    Ok(Output::Event(Event::Closed)) => {
                        let _ = events.send(BrowserEvent::Closed);
                    }
                    // Only the phone's own clock said so: the Host fell silent.
                    Ok(Output::Event(Event::IceConnectionStateChange(
                        IceConnectionState::Disconnected,
                    ))) => return,
                    Ok(Output::Event(_)) => {}
                    Err(_) => return,
                }
            };
            if !rtc.is_alive() {
                return;
            }
            tokio::select! {
                received = socket.recv_from(&mut buf) => {
                    let Ok((len, source)) = received else { return };
                    let Ok(contents) = buf[..len].try_into() else { continue };
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: str0m::net::Protocol::Udp,
                            source,
                            destination: local,
                            contents,
                        },
                    );
                    if rtc.handle_input(input).is_err() {
                        return;
                    }
                }
                _ = tokio::time::sleep_until(deadline.into()) => {
                    if rtc.handle_input(Input::Timeout(Instant::now())).is_err() {
                        return;
                    }
                }
                command = commands.recv(), if open => match command {
                    Some(BrowserCommand::Write(frame)) => {
                        // None once the Host ended the connection.
                        if let Some(mut channel) = rtc.channel(channel) {
                            assert!(channel.write(false, frame.as_bytes()).unwrap());
                        }
                    }
                    None => return,
                },
            }
        }
    }

    /// Drive the Host over its real socket until both ends opened the channel.
    async fn open_host(
        host: &mut HostWebRtcPeer,
        socket: &tokio::net::UdpSocket,
        browser_events: &mut tokio::sync::mpsc::UnboundedReceiver<BrowserEvent>,
    ) {
        let local = socket.local_addr().unwrap();
        let mut buf = vec![0; 2048];
        let (mut host_open, mut browser_open) = (false, false);
        loop {
            if host_open && browser_open {
                return;
            }
            let deadline = loop {
                match host.poll_output().unwrap() {
                    Output::Transmit(packet) => {
                        socket
                            .send_to(&packet.contents, packet.destination)
                            .await
                            .unwrap();
                    }
                    Output::Timeout(deadline) => break deadline,
                    Output::Event(Event::ChannelOpen(_, _)) => host_open = true,
                    Output::Event(_) => {}
                }
            };
            tokio::select! {
                event = browser_events.recv(), if !browser_open => {
                    browser_open = matches!(event, Some(BrowserEvent::Open));
                }
                received = socket.recv_from(&mut buf) => {
                    let (len, source) = received.unwrap();
                    host.handle_input(Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: str0m::net::Protocol::Udp,
                            source,
                            destination: local,
                            contents: buf[..len].try_into().unwrap(),
                        },
                    ))
                    .unwrap();
                }
                _ = tokio::time::sleep_until(deadline.into()) => {
                    host.handle_input(Input::Timeout(Instant::now())).unwrap();
                }
            }
        }
    }

    struct LiveSession {
        project: gwt_core::repo_hash::ProjectKey,
        hub: crate::project_transport::ClientHub,
        authorization:
            std::sync::Arc<std::sync::RwLock<crate::mobile_connection::MobileAuthorization>>,
        device_id: String,
        session: crate::mobile_transport::MobileSession,
        browser: tokio::sync::mpsc::UnboundedSender<BrowserCommand>,
        browser_events: tokio::sync::mpsc::UnboundedReceiver<BrowserEvent>,
        _dir: tempfile::TempDir,
    }

    const LIVE_NOW: u64 = 1_000_000;
    const LIVE_PANE: &str = "claude-1";

    /// A Host and browser on real loopback UDP sockets, connected and
    /// authenticated, with the Host session not yet driven.
    async fn live_session() -> LiveSession {
        use std::sync::{Arc, RwLock};

        use gwt_core::repo_hash::ProjectKey;
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };

        use crate::{
            mobile_connection::{MobileAuthorization, MobileConnection},
            mobile_transport::MobileSession,
            project_transport::ClientHub,
        };

        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut authorization =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &host_identity())
                .unwrap();
        authorization.enable();
        let pending = authorization
            .request_pairing(
                "Phone",
                key.public_key().as_ref(),
                project.clone(),
                LIVE_NOW,
            )
            .unwrap();
        let device = authorization.approve(&pending.id, LIVE_NOW).unwrap();
        let authorization = Arc::new(RwLock::new(authorization));

        let host_socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let browser_socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let now = Instant::now();
        let mut browser = Rtc::new(now);
        browser
            .add_local_candidate(
                Candidate::host(browser_socket.local_addr().unwrap(), "udp").unwrap(),
            )
            .unwrap();
        let mut changes = browser.sdp_api();
        let channel = changes.add_channel("mobile".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        let (mut host, answer) = HostWebRtcPeer::accept_offer(
            host_identity(),
            Uuid::new_v4(),
            &offer.to_sdp_string(),
            Candidate::host(host_socket.local_addr().unwrap(), "udp").unwrap(),
            now,
        )
        .unwrap();
        browser
            .sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap())
            .unwrap();

        let (browser_tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, mut browser_events) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(run_browser(
            browser,
            browser_socket,
            channel,
            commands,
            events,
        ));
        // A hang here fails by the test runner's timeout.
        open_host(&mut host, &host_socket, &mut browser_events).await;

        let peer = host.peer_binding().unwrap();
        let session = {
            let mut auth = authorization.write().unwrap();
            auth.claim_reconnect(device.id(), host.connection_id, LIVE_NOW)
                .unwrap();
            let challenge = auth
                .challenge_peer_bound(device.id(), &project, &peer, LIVE_NOW)
                .unwrap();
            let proof = key.sign(&rng, &challenge.signing_payload).unwrap();
            auth.authenticate_peer_bound(&challenge.id, &peer, proof.as_ref(), LIVE_NOW)
                .unwrap()
        };
        let connection = Arc::new(MobileConnection::new(authorization.clone(), session));
        LiveSession {
            project: project.clone(),
            hub: ClientHub::default(),
            authorization,
            device_id: device.id().to_owned(),
            session: MobileSession {
                peer: host,
                socket: host_socket.into(),
                connection,
                client_id: "phone".into(),
                project,
            },
            browser: browser_tx,
            browser_events,
            _dir: dir,
        }
    }

    async fn wait_for_client(hub: &crate::project_transport::ClientHub) {
        while hub.scope("phone").is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drives_an_authenticated_session_between_the_queue_and_the_host_input() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use serde_json::Value;

        use crate::{
            mobile_connection::AuthorizationError,
            mobile_transport::{drive_peer, MobileSessionEnd},
            project_transport::OutboundEvent,
            protocol::BackendEvent,
        };

        let LiveSession {
            project,
            hub,
            authorization,
            device_id,
            session,
            browser,
            mut browser_events,
            _dir,
        } = live_session().await;
        let (inputs, mut submitted) = tokio::sync::mpsc::unbounded_channel();
        let (_stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            session,
            hub.clone(),
            move |request| {
                let _ = inputs.send(request);
            },
            |_| {},
            |_| {},
            |id: &str| id == LIVE_PANE,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&hub).await;

        let input = |window: &str, sequence: u64| {
            BrowserCommand::Write(format!(
                r#"{{"type":"terminal_input","window":"{window}","data":"ls\r","sequence":"{sequence}"}}"#
            ))
        };
        // An input for a pane outside the scope is dropped and the session stays.
        browser.send(input("other-pane", 0)).unwrap();
        browser.send(input(LIVE_PANE, 0)).unwrap();
        let request = submitted.recv().await.expect("no input reached the Host");
        assert_eq!(request.window_id(), LIVE_PANE);
        assert_eq!(request.data(), "ls\r");
        assert_eq!(
            request.dispatch(
                || Some(project.clone()),
                || LIVE_NOW,
                |window, data| Ok((window.to_owned(), data.to_owned()))
            ),
            Ok((LIVE_PANE.to_owned(), "ls\r".to_owned()))
        );

        // Only the admitted pane's output reaches the browser.
        let output = |id: &str, data: &[u8]| {
            OutboundEvent::project(
                project.clone(),
                BackendEvent::TerminalOutput {
                    id: id.into(),
                    data_base64: STANDARD.encode(data),
                },
            )
        };
        hub.dispatch(vec![
            output("other-pane", b"hidden"),
            output(LIVE_PANE, b"visible"),
        ]);
        let frame = loop {
            match browser_events.recv().await {
                Some(BrowserEvent::Data(data)) => break data,
                Some(BrowserEvent::Open) => {}
                Some(BrowserEvent::Closed) | None => panic!("no output reached the browser"),
            }
        };
        let frame: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(frame["kind"], "terminal_output");
        assert_eq!(frame["id"], LIVE_PANE);
        assert_eq!(frame["data_base64"], STANDARD.encode(b"visible"));

        // Revocation ends the session without further traffic.
        authorization.write().unwrap().revoke(&device_id).unwrap();
        let end = driver.await.unwrap();
        assert_eq!(
            end,
            MobileSessionEnd::Authorization(AuthorizationError::Revoked)
        );
        assert!(hub.scope("phone").is_none());
        assert!(submitted.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_phone_that_shows_its_project_gets_it_and_hears_of_its_asks() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use serde_json::{json, Value};

        use crate::{
            mobile_project::{MobileAsk, MobilePm, MobileProjectRequest, MobileProjectView},
            mobile_transport::drive_peer,
            project_transport::OutboundEvent,
            protocol::BackendEvent,
        };

        let LiveSession {
            project,
            hub,
            authorization,
            device_id,
            session,
            browser,
            mut browser_events,
            _dir,
        } = live_session().await;
        let (requests, mut requested) = tokio::sync::mpsc::unbounded_channel();
        let (_stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            session,
            hub.clone(),
            |_| panic!("no key was pressed"),
            |_| {},
            move |request| {
                let _ = requests.send(request);
            },
            |id: &str| id == LIVE_PANE,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&hub).await;
        let write = |frame: Value| {
            browser
                .send(BrowserCommand::Write(frame.to_string()))
                .unwrap()
        };
        let mut next = async || loop {
            match browser_events.recv().await {
                Some(BrowserEvent::Data(data)) => {
                    break serde_json::from_slice::<Value>(&data).unwrap()
                }
                Some(BrowserEvent::Open) => {}
                Some(BrowserEvent::Closed) | None => panic!("the session ended"),
            }
        };

        write(json!({"type": "project_open"}));
        let name = crate::process::current_hostname();
        assert_eq!(
            next().await,
            json!({
                "kind": "computer", "name": name, "os": std::env::consts::OS, "quiet": true,
                "screens": crate::mobile_screen::SCREENS,
                "pm_files": true,
                "pm_once": true,
                "answers": true,
            })
        );
        // mobile-remote-access AC-091: it says at once that it is there.
        let mut last = 0;
        for asked in 0..3 {
            write(json!({"type": "are_you_there", "at": asked}));
            let word = next().await;
            assert_eq!(word["type"], "here");
            assert_eq!(word["asked"], asked);
            let at = word["at"].as_u64().unwrap();
            assert!(at >= last, "its time goes on");
            last = at;
        }
        // While something long comes in it says so, also when nobody reads it.
        for sequence in 0..40 {
            write(json!({"type": "terminal_input", "window": "other", "data": "x".repeat(2_000), "sequence": sequence.to_string()}));
        }
        let mark = next().await;
        assert_eq!(mark["type"], "sent");
        assert!(mark["at"].as_u64().unwrap() >= last);
        assert!(mark["got"].as_u64().unwrap() > 0);
        // From here on only what it marks.
        let mut next = async || loop {
            let frame = next().await;
            if frame["type"] != "sent" {
                break frame;
            }
        };
        let Some(MobileProjectRequest::View {
            project: asked,
            reply,
        }) = requested.recv().await
        else {
            panic!("no view was asked for");
        };
        assert_eq!(asked, project);
        let view = MobileProjectView {
            pm: MobilePm::Ready,
            messages: Vec::new(),
            questions: Vec::new(),
            problem: None,
            tasks: Vec::new(),
            pm_window: Some(LIVE_PANE.into()),
            pm_asks: None,
            working: false,
            run: "run".into(),
            talk_problem: None,
        };
        reply.try_send(view.clone()).unwrap();
        let frame = next().await;
        assert_eq!(frame["type"], "snapshot_chunk");
        let sent = STANDARD
            .decode(frame["data_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&sent).unwrap(),
            serde_json::to_value(&view).unwrap()
        );

        write(json!({"type": "project_ask", "id": 7, "ask": {"ask": "tell", "text": "Hi"}}));
        let request = loop {
            match requested.recv().await.unwrap() {
                MobileProjectRequest::Ask(request) => break request,
                // The same view again is not sent again.
                MobileProjectRequest::View { reply, .. } => {
                    reply.try_send(view.clone()).unwrap();
                }
                _ => unreachable!("nothing else was sent"),
            }
        };
        assert_eq!((request.id, request.client_id.as_str()), (7, "phone"));
        assert_eq!(
            request.ask,
            MobileAsk::Tell {
                text: "Hi".into(),
                files: Vec::new(),
                name: None,
            }
        );
        assert!(request.access.is_open(&authorization, LIVE_NOW));
        let result = |request_id| {
            OutboundEvent::reply(
                "phone",
                BackendEvent::PaneSendResult {
                    ok: false,
                    window_id: None,
                    error: Some("No PM".into()),
                    request_id: Some(request_id),
                    message_id: None,
                },
            )
        };
        // Only the outcome of the phone's own ask is passed on.
        hub.dispatch(vec![result(8), result(7)]);
        assert_eq!(
            next().await,
            json!({"kind": "mobile_ask_result", "id": 7, "error": "No PM"})
        );

        // mobile-remote-access AC-061: each turn of the PM that begins or ends is
        // in the talk without the wait for the next regular view.
        let turns = 4;
        let began = std::time::Instant::now();
        for turn in 0..turns {
            let shown = MobileProjectView {
                working: turn % 2 == 0,
                ..view.clone()
            };
            hub.dispatch(vec![OutboundEvent::project(
                project.clone(),
                BackendEvent::TerminalStatus {
                    id: LIVE_PANE.into(),
                    status: crate::WindowProcessStatus::Running,
                    detail: None,
                    error_code: None,
                    retryable: None,
                },
            )]);
            let Some(MobileProjectRequest::View { reply, .. }) = requested.recv().await else {
                panic!("no view was asked for");
            };
            reply.try_send(shown.clone()).unwrap();
            let frame = next().await;
            let sent = STANDARD
                .decode(frame["data_base64"].as_str().unwrap())
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&sent).unwrap(),
                serde_json::to_value(&shown).unwrap()
            );
        }
        let regular = crate::mobile_transport::VIEW_INTERVAL * turns;
        // test-hygiene: allow-wall-clock-deadline Regular views alone take four full intervals; this must be well below.
        assert!(began.elapsed() < regular * 3 / 4);

        authorization.write().unwrap().revoke(&device_id).unwrap();
        assert!(!request.access.is_open(&authorization, LIVE_NOW));
        driver.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_phone_hears_of_windows_that_open_later() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use serde_json::Value;

        use crate::{
            mobile_transport::{drive_peer, MobileScreens},
            persistence::{default_workspace_state, ProjectKind},
            project_transport::OutboundEvent,
            protocol::{AppStateView, BackendEvent, ProjectTabView, WorkspaceView},
        };

        let mut live = live_session().await;
        let (hub, project) = (live.hub.clone(), live.project.clone());
        let (resyncs, mut asked) = tokio::sync::mpsc::unbounded_channel();
        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            live.session,
            hub.clone(),
            |_| panic!("no input was sent"),
            move |request| {
                let _ = resyncs.send(request);
            },
            |_| {},
            |_: &str| true,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&hub).await;
        assert!(
            !hub.has_project_browser_clients(&project),
            "a phone is not an open page of the PC"
        );
        let tab = |windows: usize| ProjectTabView {
            id: "tab-1".into(),
            project_key: project.to_string(),
            title: "Project".into(),
            project_root: "/project".into(),
            place_names: Vec::new(),
            project_scope: project.to_string(),
            kind: ProjectKind::Git,
            workspace: WorkspaceView {
                windows: default_workspace_state().windows[..windows].to_vec(),
                work_items: Vec::new(),
                launches: Vec::new(),
                not_resumed: Vec::new(),
            },
            running_agent_count: 0,
            running_agents: Vec::new(),
            execution: None,
        };
        let changed = || {
            hub.dispatch(vec![OutboundEvent::project(
                project.clone(),
                BackendEvent::WorkspaceState {
                    workspace: AppStateView {
                        app_version: "test".into(),
                        tabs: vec![tab(1)],
                        active_tab_id: None,
                        recent_projects: Vec::new(),
                    },
                },
            )]);
        };
        let mut windows = async || loop {
            match live.browser_events.recv().await {
                Some(BrowserEvent::Data(data)) => {
                    let frame: Value = serde_json::from_slice(&data).unwrap();
                    if frame["type"] != "snapshot_chunk" {
                        continue;
                    }
                    let sent = STANDARD
                        .decode(frame["data_base64"].as_str().unwrap())
                        .unwrap();
                    let sent: Value = serde_json::from_slice(&sent).unwrap();
                    let tab = &sent["workspace"]["tabs"][0];
                    break tab["workspace"]["windows"].as_array().unwrap().len();
                }
                Some(BrowserEvent::Open) => {}
                Some(BrowserEvent::Closed) | None => panic!("the session ended"),
            }
        };

        let first = asked.recv().await.unwrap();
        assert_eq!(first.screens, MobileScreens::All);
        first.reply.try_send(tab(1)).unwrap();
        assert_eq!(windows().await, 1);

        changed();
        let list = asked.recv().await.unwrap();
        assert_eq!(
            list.screens,
            MobileScreens::Of(Vec::new()),
            "a changed list needs no screens"
        );
        list.reply.try_send(tab(2)).unwrap();
        assert_eq!(windows().await, 2);
        // The new window has a screen of its own to send, and only that goes.
        let opened = default_workspace_state().windows[1].id.clone();
        assert_eq!(
            asked.recv().await.unwrap().screens,
            MobileScreens::Of(vec![opened])
        );

        stop.send(true).unwrap();
        driver.await.unwrap();
    }

    // mobile-remote-access FR-045, AC-045
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_that_shows_no_terminal_gets_nothing_of_one_until_it_does() {
        use serde_json::{json, Value};

        use crate::{
            mobile_transport::{drive_peer, MobileScreens},
            project_transport::OutboundEvent,
            protocol::BackendEvent,
        };

        let mut live = live_session().await;
        let (hub, project) = (live.hub.clone(), live.project.clone());
        let (resyncs, mut asked) = tokio::sync::mpsc::unbounded_channel();
        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            live.session,
            hub.clone(),
            |_| panic!("no input was sent"),
            move |request| {
                let _ = resyncs.send(request);
            },
            |_| {},
            |id: &str| id == LIVE_PANE,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&hub).await;
        let write = |frame: Value| {
            live.browser
                .send(BrowserCommand::Write(frame.to_string()))
                .unwrap()
        };
        let output = |data: &str| {
            hub.dispatch(vec![OutboundEvent::project(
                project.clone(),
                BackendEvent::TerminalOutput {
                    id: LIVE_PANE.into(),
                    data_base64: data.into(),
                },
            )])
        };
        let mut next = async || loop {
            match live.browser_events.recv().await {
                Some(BrowserEvent::Data(data)) => {
                    break serde_json::from_slice::<Value>(&data).unwrap()
                }
                Some(BrowserEvent::Open) => {}
                Some(BrowserEvent::Closed) | None => panic!("the session ended"),
            }
        };

        write(json!({"type": "terminals", "on": false}));
        write(json!({"type": "project_open"}));
        assert_eq!(next().await["kind"], "computer");
        output("aGlkZGVu");
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        assert!(asked.try_recv().is_err(), "no screen was asked for");

        write(json!({"type": "terminals", "on": true}));
        assert_eq!(asked.recv().await.unwrap().screens, MobileScreens::All);
        output("c2hvd24=");
        assert_eq!(next().await["data_base64"], "c2hvd24=");

        // FR-062: a page that says which one it shows gets that one alone.
        write(json!({"type": "terminal_watch", "window": null}));
        assert_eq!(
            asked.recv().await.unwrap().screens,
            MobileScreens::Of(Vec::new())
        );
        output("dW5zZWVu");
        write(json!({"type": "snapshot_resync"}));
        assert_eq!(
            asked.recv().await.unwrap().screens,
            MobileScreens::Of(Vec::new()),
            "nor when it asks for all of it again"
        );
        write(json!({"type": "terminal_watch", "window": LIVE_PANE}));
        assert_eq!(
            asked.recv().await.unwrap().screens,
            MobileScreens::Of(vec![LIVE_PANE.into()])
        );
        output("c2Vlbg==");
        assert_eq!(next().await["data_base64"], "c2Vlbg==");

        // FR-064: the phone hears why its connection is about to end.
        for on in [true, false] {
            hub.set_updating(on);
            assert_eq!(next().await, json!({"type": "updating", "on": on}));
        }

        stop.send(true).unwrap();
        driver.await.unwrap();
    }

    /// The terminal output the phone gets. Fails when the Host ends the
    /// connection without a word and leaves the phone to its own clock.
    async fn output_until_the_goodbye(
        mut events: tokio::sync::mpsc::UnboundedReceiver<BrowserEvent>,
    ) -> Vec<u8> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};

        let (mut output, mut told) = (Vec::new(), false);
        while let Some(event) = events.recv().await {
            match event {
                BrowserEvent::Data(frame) => {
                    let frame: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                    if let Some(data) = frame["data_base64"].as_str() {
                        output.extend(STANDARD.decode(data).unwrap());
                    }
                }
                BrowserEvent::Closed => told = true,
                BrowserEvent::Open => {}
            }
        }
        assert!(told, "the Host only fell silent");
        output
    }

    // mobile-remote-access FR-024
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_session_that_cannot_send_any_more_tells_the_phone() {
        use crate::{
            mobile_transport::{drive_peer, MobileSessionEnd},
            project_transport::OutboundEvent,
            protocol::BackendEvent,
        };

        let mut live = live_session().await;
        live.session.peer.channel_id = None;
        let (_stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            live.session,
            live.hub.clone(),
            |_| panic!("nothing was typed"),
            |_| {},
            |_| {},
            |id: &str| id == LIVE_PANE,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&live.hub).await;
        live.hub.dispatch(vec![OutboundEvent::project(
            live.project.clone(),
            BackendEvent::TerminalOutput {
                id: LIVE_PANE.into(),
                data_base64: "eA==".into(),
            },
        )]);
        assert_eq!(driver.await.unwrap(), MobileSessionEnd::PeerClosed);
        assert_eq!(output_until_the_goodbye(live.browser_events).await, b"");
    }

    // mobile-remote-access FR-024: ending an access waits for no network. A
    // hang here fails by the test runner's timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_goodbye_that_cannot_leave_holds_nothing_up() {
        let mut live = live_session().await;
        let stuck = live.session.socket.stuck();
        crate::mobile_transport::say_goodbye(&mut live.session.peer, &stuck).await;
        assert!(live.session.peer.is_alive(), "the goodbye left after all");
    }

    // mobile-remote-access FR-024: the goodbye opens no way back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn nothing_passes_either_way_once_the_access_ended() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};

        use crate::{
            mobile_connection::AuthorizationError,
            mobile_transport::{drive_peer, MobileSessionEnd},
            project_transport::OutboundEvent,
            protocol::BackendEvent,
        };

        let live = live_session().await;
        let (inputs, mut submitted) = tokio::sync::mpsc::unbounded_channel();
        let (_stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            live.session,
            live.hub.clone(),
            // The request goes at once, so that it holds no place of the next.
            move |request| {
                let _ = inputs.send(request.data().to_owned());
            },
            |_| {},
            |_| {},
            |id: &str| id == LIVE_PANE,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&live.hub).await;
        // The phone types and the terminal writes, both without a pause.
        let (hub, project, browser) = (live.hub.clone(), live.project.clone(), live.browser);
        let both_ways = |text: &str, sequences: std::ops::Range<u64>| {
            for sequence in sequences {
                let _ = browser.send(BrowserCommand::Write(format!(
                    r#"{{"type":"terminal_input","window":"{LIVE_PANE}","data":"{text}","sequence":"{sequence}"}}"#
                )));
                hub.dispatch(vec![OutboundEvent::project(
                    project.clone(),
                    BackendEvent::TerminalOutput {
                        id: LIVE_PANE.into(),
                        data_base64: STANDARD.encode(text),
                    },
                )]);
            }
        };
        both_ways("a", 0..100);
        assert_eq!(submitted.recv().await.unwrap(), "a");
        live.authorization
            .write()
            .unwrap()
            .revoke(&live.device_id)
            .unwrap();
        both_ways("z", 100..200);
        assert_eq!(
            driver.await.unwrap(),
            MobileSessionEnd::Authorization(AuthorizationError::Revoked)
        );
        let output = output_until_the_goodbye(live.browser_events).await;
        assert!(!output.contains(&b'z'), "written after the access ended");
        while let Some(typed) = submitted.recv().await {
            assert_eq!(typed, "a", "typed after the access ended");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_request_ends_the_session_and_unregisters_its_client() {
        use crate::mobile_transport::{drive_peer, MobileSessionEnd};

        let live = live_session().await;
        let hub = live.hub.clone();
        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let driver = tokio::spawn(drive_peer(
            live.session,
            hub.clone(),
            |_| panic!("no input was sent"),
            |_| {},
            |_| {},
            |id: &str| id == LIVE_PANE,
            || LIVE_NOW,
            stop_rx,
        ));
        wait_for_client(&hub).await;
        stop.send(true).unwrap();
        let end = driver.await.unwrap();
        assert_eq!(end, MobileSessionEnd::Stopped);
        assert!(hub.scope("phone").is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_launcher_routes_session_input_to_the_host_transport_until_it_stops() {
        use std::sync::Arc;

        use crate::{
            agent_capability::AgentCapabilityRegistry,
            mobile_transport::{MobileSessionEnd, MobileSessionLauncher},
            project_transport::{TransportEvent, TransportState},
        };

        let live = live_session().await;
        let hub = live.hub.clone();
        let (host_inputs, mut received) = tokio::sync::mpsc::unbounded_channel();
        let transport = TransportState::new(
            hub.clone(),
            AgentCapabilityRegistry::default(),
            "host-instance".into(),
            Arc::new(move |event| {
                if let TransportEvent::MobileInput(request) = event {
                    let _ = host_inputs.send(request);
                }
            }),
        );
        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let launcher = MobileSessionLauncher::new(
            tokio::runtime::Handle::current(),
            transport,
            hub.clone(),
            stop_rx,
            || LIVE_NOW,
        );
        let session = launcher.launch(live.session, |id: &str| id == LIVE_PANE);
        wait_for_client(&hub).await;

        live.browser
            .send(BrowserCommand::Write(format!(
                r#"{{"type":"terminal_input","window":"{LIVE_PANE}","data":"pwd\r","sequence":"0"}}"#
            )))
            .unwrap();
        let request = received
            .recv()
            .await
            .expect("no input reached the Host transport");
        assert_eq!(request.window_id(), LIVE_PANE);
        assert_eq!(request.data(), "pwd\r");
        assert_eq!(request.client_id(), "phone");

        assert!(!launcher.is_stopped());
        stop.send(true).unwrap();
        assert!(launcher.is_stopped());
        assert_eq!(session.await.unwrap(), MobileSessionEnd::Stopped);
        assert!(hub.scope("phone").is_none());
    }

    /// An approved device whose reconnect the registration client already
    /// bound to `connection_id` on the ledger.
    struct ReconnectFixture {
        project: gwt_core::repo_hash::ProjectKey,
        authorization:
            std::sync::Arc<std::sync::RwLock<crate::mobile_connection::MobileAuthorization>>,
        device_id: String,
        key: ring::signature::EcdsaKeyPair,
        connection_id: Uuid,
        _dir: tempfile::TempDir,
    }

    fn signing_key() -> ring::signature::EcdsaKeyPair {
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap()
    }

    fn reconnect_fixture() -> ReconnectFixture {
        use std::sync::{Arc, RwLock};

        use gwt_core::repo_hash::ProjectKey;
        use ring::signature::KeyPair;

        use crate::mobile_connection::MobileAuthorization;

        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let key = signing_key();
        let dir = tempfile::tempdir().unwrap();
        let mut authorization =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &host_identity())
                .unwrap();
        authorization.enable();
        let pending = authorization
            .request_pairing(
                "Phone",
                key.public_key().as_ref(),
                project.clone(),
                LIVE_NOW,
            )
            .unwrap();
        let device = authorization.approve(&pending.id, LIVE_NOW).unwrap();
        let connection_id = Uuid::new_v4();
        authorization
            .claim_reconnect(device.id(), connection_id, LIVE_NOW)
            .unwrap();
        ReconnectFixture {
            project,
            authorization: Arc::new(RwLock::new(authorization)),
            device_id: device.id().to_owned(),
            key,
            connection_id,
            _dir: dir,
        }
    }

    /// The browser end of a reconnected session, after its proof was sent.
    struct ReconnectBrowser {
        commands: tokio::sync::mpsc::UnboundedSender<BrowserCommand>,
        _events: tokio::sync::mpsc::UnboundedReceiver<BrowserEvent>,
    }

    /// Run the browser side of a reconnect over the relayed signals: offer,
    /// accept the Host answer, connect over a real socket, then answer the
    /// Host's challenge with a proof signed by `key`. `relay` carries each
    /// browser signal to the Host.
    async fn reconnect_browser<T>(
        connection_id: Uuid,
        key: &ring::signature::EcdsaKeyPair,
        relay: &tokio::sync::mpsc::Sender<T>,
        wrap: impl Fn(super::super::signal::BrowserSignal) -> T,
        outbound: &mut tokio::sync::mpsc::Receiver<
            super::super::registration_client::OutboundSignal,
        >,
    ) -> ReconnectBrowser {
        use super::super::signal::{BrowserSignal, HostSignal};

        let browser_socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut browser = Rtc::new(Instant::now());
        browser
            .add_local_candidate(
                Candidate::host(browser_socket.local_addr().unwrap(), "udp").unwrap(),
            )
            .unwrap();
        let mut changes = browser.sdp_api();
        let channel = changes.add_channel("mobile".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        let send = |signal| relay.send(wrap(signal));
        if send(BrowserSignal::Offer {
            sdp: offer.to_sdp_string(),
        })
        .await
        .is_err()
        {
            panic!("the Host stopped reading signals");
        }
        let answer = outbound.recv().await.expect("the Host sent no answer");
        assert_eq!(answer.connection_id, connection_id);
        let HostSignal::Answer { sdp } = answer.signal else {
            panic!("the Host's first signal was not its answer");
        };
        browser
            .sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(&sdp).unwrap())
            .unwrap();
        let (commands_tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, browser_events) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(run_browser(
            browser,
            browser_socket,
            channel,
            commands,
            events,
        ));

        // A hang here fails by the test runner's timeout.
        let (challenge_id, signing_payload) = loop {
            let signal = outbound.recv().await.expect("the Host sent no challenge");
            assert_eq!(signal.connection_id, connection_id);
            match signal.signal {
                HostSignal::AuthChallenge {
                    challenge_id,
                    signing_payload,
                } => break (challenge_id, signing_payload),
                HostSignal::Candidate { .. } | HostSignal::EndOfCandidates {} => {}
                other => panic!("unexpected Host signal {other:?}"),
            }
        };
        let signature = key
            .sign(&ring::rand::SystemRandom::new(), signing_payload.as_bytes())
            .unwrap();
        if send(BrowserSignal::AuthProof {
            challenge_id,
            signature: signature.as_ref().to_vec(),
        })
        .await
        .is_err()
        {
            panic!("the Host stopped reading signals");
        }
        ReconnectBrowser {
            commands: commands_tx,
            _events: browser_events,
        }
    }

    /// Reconnect through `establish_reconnect` directly and return its result.
    async fn reconnect_with(
        fixture: &ReconnectFixture,
        key: &ring::signature::EcdsaKeyPair,
    ) -> Result<crate::mobile_transport::MobileSession, crate::mobile_transport::EstablishError>
    {
        use super::super::registration_client::OutboundSignal;
        use crate::mobile_transport::{establish_reconnect, MobileReconnect};

        let (signals, signal_rx) = tokio::sync::mpsc::channel(16);
        let (outbound_tx, mut outbound) = tokio::sync::mpsc::channel::<OutboundSignal>(16);
        let host = tokio::spawn(establish_reconnect(
            MobileReconnect {
                host: host_identity(),
                connection_id: fixture.connection_id,
                device_id: fixture.device_id.clone(),
                client_id: "phone".into(),
                socket: tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap(),
                authorization: fixture.authorization.clone(),
            },
            signal_rx,
            outbound_tx,
            || LIVE_NOW,
        ));
        let _browser =
            reconnect_browser(fixture.connection_id, key, &signals, |s| s, &mut outbound).await;
        host.await.unwrap()
    }

    /// Host transport whose mobile input arrives on the returned receiver.
    fn input_transport(
        hub: &crate::project_transport::ClientHub,
    ) -> (
        crate::project_transport::TransportState,
        tokio::sync::mpsc::UnboundedReceiver<
            std::sync::Arc<crate::mobile_connection::MobileInputRequest>,
        >,
    ) {
        use crate::{
            agent_capability::AgentCapabilityRegistry,
            project_transport::{TransportEvent, TransportState},
        };

        let (host_inputs, received) = tokio::sync::mpsc::unbounded_channel();
        let transport = TransportState::new(
            hub.clone(),
            AgentCapabilityRegistry::default(),
            "host-instance".into(),
            std::sync::Arc::new(move |event| {
                if let TransportEvent::MobileInput(request) = event {
                    let _ = host_inputs.send(request);
                }
            }),
        );
        (transport, received)
    }

    fn reconnect_routes(
        fixture: &ReconnectFixture,
        hub: &crate::project_transport::ClientHub,
        transport: crate::project_transport::TransportState,
        stop: tokio::sync::watch::Receiver<bool>,
    ) -> crate::mobile_transport::ReconnectRoutes {
        use crate::mobile_transport::{MobileSessionLauncher, ReconnectRoutes};

        ReconnectRoutes {
            host: host_identity(),
            bind_ip: [127, 0, 0, 1].into(),
            authorization: fixture.authorization.clone(),
            launcher: MobileSessionLauncher::new(
                tokio::runtime::Handle::current(),
                transport,
                hub.clone(),
                stop,
                || LIVE_NOW,
            ),
            allows_pane: std::sync::Arc::new(|id: &str| id == LIVE_PANE),
            now: || LIVE_NOW,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn routed_reconnect_events_reach_the_host_transport_as_session_input() {
        use super::super::registration_client::ConnectionEvent;
        use crate::{mobile_transport::route_reconnects, project_transport::ClientHub};

        let fixture = reconnect_fixture();
        let hub = ClientHub::default();
        let (transport, mut received) = input_transport(&hub);
        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let (events, events_rx) = tokio::sync::mpsc::channel(64);
        let (outbound_tx, mut outbound) = tokio::sync::mpsc::channel(64);
        let router = tokio::spawn(route_reconnects(
            reconnect_routes(&fixture, &hub, transport, stop_rx),
            events_rx,
            outbound_tx,
        ));

        let connection_id = fixture.connection_id;
        events
            .send(ConnectionEvent::Reconnect {
                connection_id,
                device_id: Uuid::parse_str(&fixture.device_id).unwrap(),
            })
            .await
            .unwrap();
        let browser = reconnect_browser(
            connection_id,
            &fixture.key,
            &events,
            |signal| ConnectionEvent::Signal {
                connection_id,
                signal,
            },
            &mut outbound,
        )
        .await;
        let client = format!("mobile-{connection_id}");
        while hub.scope(&client).is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        browser
            .commands
            .send(BrowserCommand::Write(format!(
                r#"{{"type":"terminal_input","window":"{LIVE_PANE}","data":"pwd\r","sequence":"0"}}"#
            )))
            .unwrap();
        let request = received
            .recv()
            .await
            .expect("no input reached the Host transport");
        assert_eq!(request.window_id(), LIVE_PANE);
        assert_eq!(request.data(), "pwd\r");
        assert_eq!(request.client_id(), client);

        drop(events);
        router.await.unwrap();
        stop.send(true).unwrap();
        while hub.scope(&client).is_some() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[tokio::test]
    async fn closed_unknown_and_claimed_connections_get_no_host_signal() {
        use super::super::{
            registration_client::ConnectionEvent,
            signal::{BrowserSignal, HostSignal},
        };
        use crate::{mobile_transport::route_reconnects, project_transport::ClientHub};

        let fixture = reconnect_fixture();
        let hub = ClientHub::default();
        let (transport, _received) = input_transport(&hub);
        let (_stop, stop_rx) = tokio::sync::watch::channel(false);
        let (events, events_rx) = tokio::sync::mpsc::channel(64);
        let (outbound_tx, mut outbound) = tokio::sync::mpsc::channel(64);
        let router = tokio::spawn(route_reconnects(
            reconnect_routes(&fixture, &hub, transport, stop_rx),
            events_rx,
            outbound_tx,
        ));
        // A valid offer, so only the routing decides whether the Host answers.
        let offer = || {
            let mut browser = Rtc::new(Instant::now());
            browser.add_local_candidate(candidate(9)).unwrap();
            let mut changes = browser.sdp_api();
            changes.add_channel("mobile".to_owned());
            let (offer, _) = changes.apply().unwrap();
            BrowserSignal::Offer {
                sdp: offer.to_sdp_string(),
            }
        };
        let unknown = Uuid::new_v4();
        let claimed = Uuid::new_v4();
        for event in [
            ConnectionEvent::Signal {
                connection_id: unknown,
                signal: offer(),
            },
            ConnectionEvent::Claimed {
                connection_id: claimed,
                invite: [7; 32],
            },
            ConnectionEvent::Signal {
                connection_id: claimed,
                signal: offer(),
            },
            ConnectionEvent::Reconnect {
                connection_id: fixture.connection_id,
                device_id: Uuid::parse_str(&fixture.device_id).unwrap(),
            },
            ConnectionEvent::Closed {
                connection_id: fixture.connection_id,
            },
            ConnectionEvent::Signal {
                connection_id: fixture.connection_id,
                signal: offer(),
            },
        ] {
            events.send(event).await.unwrap();
        }
        // A control reconnect routed after all of them. On this
        // single-threaded runtime the router hands its connections their
        // signals in order, so a wrongly routed offer above would be answered
        // first.
        let control = Uuid::new_v4();
        for event in [
            ConnectionEvent::Reconnect {
                connection_id: control,
                device_id: Uuid::parse_str(&fixture.device_id).unwrap(),
            },
            ConnectionEvent::Signal {
                connection_id: control,
                signal: offer(),
            },
        ] {
            events.send(event).await.unwrap();
        }
        let first = outbound.recv().await.expect("the Host sent no signal");
        assert_eq!(first.connection_id, control, "the Host sent a signal");
        assert!(matches!(first.signal, HostSignal::Answer { .. }));
        drop(events);
        router.await.unwrap();
        assert!(outbound.recv().await.is_none(), "the Host sent a signal");
        assert!(hub
            .scope(&format!("mobile-{}", fixture.connection_id))
            .is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reconnect_proof_over_the_relayed_signals_yields_an_authenticated_session() {
        let fixture = reconnect_fixture();
        let mut session = reconnect_with(&fixture, &fixture.key)
            .await
            .expect("the reconnect was not established");
        assert_eq!(session.project, fixture.project);
        assert_eq!(session.client_id, "phone");
        let peer = session.peer.peer_binding().expect("the peer is not bound");
        session
            .connection
            .with_authorized_read(&fixture.project, &peer, || LIVE_NOW, || Ok(()))
            .expect("the established session may not read its Project");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reconnect_proof_signed_by_another_key_yields_no_session() {
        use crate::{mobile_connection::AuthorizationError, mobile_transport::EstablishError};

        let fixture = reconnect_fixture();
        let result = reconnect_with(&fixture, &signing_key()).await;
        assert!(matches!(
            result,
            Err(EstablishError::Authorization(
                AuthorizationError::InvalidSignature
            ))
        ));
    }

    #[tokio::test]
    async fn a_reconnect_fails_without_an_offer_first() {
        use super::super::signal::BrowserSignal;
        use crate::mobile_transport::{establish_reconnect, EstablishError, MobileReconnect};

        for first in [
            None,
            Some(BrowserSignal::AuthProof {
                challenge_id: "c".into(),
                signature: vec![0; 64],
            }),
        ] {
            let fixture = reconnect_fixture();
            let (signals, signal_rx) = tokio::sync::mpsc::channel(16);
            let (outbound_tx, mut outbound) = tokio::sync::mpsc::channel(16);
            if let Some(signal) = first {
                signals.send(signal).await.unwrap();
            }
            drop(signals);
            let result = establish_reconnect(
                MobileReconnect {
                    host: host_identity(),
                    connection_id: fixture.connection_id,
                    device_id: fixture.device_id.clone(),
                    client_id: "phone".into(),
                    socket: tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap(),
                    authorization: fixture.authorization.clone(),
                },
                signal_rx,
                outbound_tx,
                || LIVE_NOW,
            )
            .await;
            assert!(matches!(result, Err(EstablishError::Signal)));
            assert!(outbound.recv().await.is_none(), "the Host answered");
        }
    }

    #[test]
    fn admission_leaves_the_input_sequence_to_final_dispatch() {
        use std::sync::{Arc, RwLock};

        use gwt_core::repo_hash::ProjectKey;
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };

        use crate::{
            mobile_connection::{AuthorizationError, MobileAuthorization, MobileConnection},
            mobile_transport::{admit_command, MobileInbound},
            project_transport::{ClientHub, ClientScope},
        };

        const NOW: u64 = 1_000_000;
        let frame = br#"{"type":"terminal_input","window":"claude-1","data":"a","sequence":"0"}"#;
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let hub = ClientHub::default();
        let _queue = hub.register_scoped("phone".into(), ClientScope::Project(project.clone()));
        let client = hub.capture_project_binding("phone").unwrap();

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut authorization =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &host_identity())
                .unwrap();
        authorization.enable();
        let pending = authorization
            .request_pairing("Phone", key.public_key().as_ref(), project.clone(), NOW)
            .unwrap();
        let device = authorization.approve(&pending.id, NOW).unwrap();
        let authorization = Arc::new(RwLock::new(authorization));

        let now = Instant::now();
        let (mut browser, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        let requests = drive_until(&mut host, &mut browser, now, |host, _, output| {
            if !matches!(output, Output::Event(Event::ChannelOpen(_, _))) {
                return None;
            }
            let peer = host.peer_binding().unwrap();
            let session = {
                let mut auth = authorization.write().unwrap();
                auth.claim_reconnect(device.id(), host.connection_id, NOW)
                    .unwrap();
                let challenge = auth
                    .challenge_peer_bound(device.id(), &project, &peer, NOW)
                    .unwrap();
                let proof = key.sign(&rng, &challenge.signing_payload).unwrap();
                auth.authenticate_peer_bound(&challenge.id, &peer, proof.as_ref(), NOW)
                    .unwrap()
            };
            let connection = Arc::new(MobileConnection::new(authorization.clone(), session));
            let mut admit = || match admit_command(
                frame,
                false,
                host,
                &connection,
                &client,
                "phone",
                &project,
                || NOW,
                |id| id == "claude-1",
            ) {
                Ok(MobileInbound::TerminalInput(request)) => request,
                _ => panic!("the terminal input was not admitted"),
            };
            // Admitting the same command twice consumes nothing.
            Some((admit(), admit()))
        })
        .unwrap()
        .expect("the data channel did not open");

        let dispatch = |request: &crate::mobile_connection::MobileInputRequest| {
            request.dispatch(
                || Some(project.clone()),
                || NOW,
                |window, data| Ok((window.to_owned(), data.to_owned())),
            )
        };
        assert_eq!(
            dispatch(&requests.0),
            Ok(("claude-1".to_owned(), "a".to_owned()))
        );
        assert_eq!(dispatch(&requests.1), Err(AuthorizationError::Replay));
    }

    // A browser that heeds the Host answer cannot send an oversized frame, so
    // the oversized case drops the advertised limit from the answer it sees.
    fn send_frame(
        len: usize,
        heed_host_limit: bool,
    ) -> (Result<Option<usize>, HostWebRtcError>, bool) {
        let now = Instant::now();
        let mut browser = Rtc::new(now);
        browser.add_local_candidate(candidate(40000)).unwrap();
        let mut changes = browser.sdp_api();
        let channel = changes.add_channel("mobile".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        let (mut host, answer) = HostWebRtcPeer::accept_offer(
            host_identity(),
            Uuid::new_v4(),
            &offer.to_sdp_string(),
            candidate(40001),
            now,
        )
        .unwrap();
        let limit = format!("a=max-message-size:{MAX_FRAME_BYTES}\r\n");
        assert!(answer.contains(&limit));
        let answer = if heed_host_limit {
            answer
        } else {
            answer.replace(&limit, "")
        };
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        browser.sdp_api().accept_answer(pending, answer).unwrap();

        let frame = vec![b'x'; len];
        let mut sent = false;
        let outcome = drive_until(&mut host, &mut browser, now, |_, browser, output| {
            if !sent {
                if let Some(mut channel) = browser.channel(channel) {
                    sent = channel.write(false, &frame).unwrap();
                }
            }
            match output {
                Output::Event(Event::ChannelData(data)) => Some(data.data.len()),
                _ => None,
            }
        });
        (outcome, host.peer_binding().is_some())
    }

    fn offer_without_host_candidate(
        now: Instant,
        offered_candidate: Option<Candidate>,
    ) -> (Rtc, HostWebRtcPeer, String) {
        let mut browser = Rtc::new(now);
        if let Some(candidate) = offered_candidate {
            browser.add_local_candidate(candidate).unwrap();
        }
        let mut changes = browser.sdp_api();
        changes.add_channel("mobile".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        let mid = offer.media_lines[0].mid().to_string();
        let (host, answer) = HostWebRtcPeer::accept_offer(
            host_identity(),
            Uuid::new_v4(),
            &offer.to_sdp_string(),
            candidate(40001),
            now,
        )
        .unwrap();
        let answer = answer
            .split_inclusive("\r\n")
            .filter(|line| !line.starts_with("a=candidate:"))
            .collect::<String>();
        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
        browser.sdp_api().accept_answer(pending, answer).unwrap();
        (browser, host, mid)
    }

    #[test]
    fn a_trickled_candidate_of_the_offered_media_starts_connectivity() {
        let now = Instant::now();
        for trickle in [false, true] {
            let (mut browser, mut host, mid) = offer_without_host_candidate(now, None);
            let trickled = browser
                .add_local_candidate(candidate(40000))
                .unwrap()
                .to_sdp_string();
            if trickle {
                host.add_remote_candidate(&trickled, Some(&mid), Some(0))
                    .unwrap();
            }
            let binding = try_handshake(&mut host, &mut browser, now);
            assert_eq!(binding.unwrap().is_some(), trickle);
        }
    }

    #[test]
    fn rejects_unusable_candidates_and_keeps_the_peer() {
        let now = Instant::now();
        let (mut browser, mut host, mid) = offer_without_host_candidate(now, None);
        let trickled = browser
            .add_local_candidate(candidate(40000))
            .unwrap()
            .to_sdp_string();
        for (candidate, sdp_mid, index) in [
            ("not a candidate", Some(mid.as_str()), Some(0)),
            // Browsers hide host addresses behind mDNS names the Host cannot use.
            (
                "candidate:1 1 udp 2113937151 0f2c9a4e-6d1b-4c7a-9e55-0a1b2c3d4e5f.local 40000 typ host",
                Some(mid.as_str()),
                Some(0),
            ),
            (trickled.as_str(), Some("other"), Some(0)),
            (trickled.as_str(), Some(mid.as_str()), Some(1)),
        ] {
            assert_eq!(
                host.add_remote_candidate(candidate, sdp_mid, index),
                Err(HostWebRtcError::Candidate)
            );
        }
        // Neither field is required, and a rejection leaves the peer usable.
        host.add_remote_candidate(&trickled, None, None).unwrap();
        assert!(try_handshake(&mut host, &mut browser, now)
            .unwrap()
            .is_some());

        host.close();
        assert_eq!(
            host.add_remote_candidate(&trickled, Some(&mid), Some(0)),
            Err(HostWebRtcError::Candidate)
        );
    }

    #[test]
    fn bounds_the_candidates_of_one_connection() {
        let now = Instant::now();
        let (_, mut host, _) = offer_without_host_candidate(now, Some(candidate(40000)));
        for port in 0..(MAX_CANDIDATES - 1) as u16 {
            host.add_remote_candidate(&candidate(41000 + port).to_sdp_string(), None, None)
                .unwrap();
        }
        assert_eq!(
            host.add_remote_candidate(&candidate(42000).to_sdp_string(), None, None),
            Err(HostWebRtcError::Candidate)
        );
    }

    #[test]
    fn binding_requires_live_dtls_with_the_offered_certificate() {
        let now = Instant::now();
        let connection_id = Uuid::new_v4();
        for valid in [true, false] {
            let mut browser = Rtc::new(now);
            browser.add_local_candidate(candidate(40000)).unwrap();
            let mut changes = browser.sdp_api();
            changes.add_channel("mobile".to_owned());
            let (offer, pending) = changes.apply().unwrap();
            let mut offer = offer.to_sdp_string();
            let browser_fingerprint = browser.direct_api().local_dtls_fingerprint().clone();
            let mut other_fingerprint = browser_fingerprint.clone();
            other_fingerprint.bytes[0] ^= 0xff;
            if valid {
                let media_start = offer.find("m=application").unwrap();
                offer.insert_str(
                    media_start,
                    &format!("a=fingerprint:{other_fingerprint}\r\n"),
                );
            } else {
                offer = offer.replace(
                    &browser_fingerprint.to_string(),
                    &other_fingerprint.to_string(),
                );
            }

            let (mut host, answer) = HostWebRtcPeer::accept_offer(
                host_identity(),
                connection_id,
                &offer,
                candidate(40001),
                now,
            )
            .unwrap();
            let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
            let advertised_host_fingerprint = answer.media_lines[0]
                .fingerprint()
                .or_else(|| answer.session.fingerprint())
                .unwrap();
            browser.sdp_api().accept_answer(pending, answer).unwrap();

            assert!(host.peer_binding().is_none());
            let binding = handshake(&mut host, &mut browser, now);
            if valid {
                let actual_host_fingerprint = browser
                    .direct_api()
                    .remote_dtls_fingerprint()
                    .unwrap()
                    .clone();
                assert_eq!(actual_host_fingerprint, advertised_host_fingerprint);
                assert_eq!(
                    binding.unwrap(),
                    PeerBinding::new(
                        host_identity(),
                        connection_id,
                        actual_host_fingerprint.bytes.try_into().unwrap(),
                        browser_fingerprint.bytes.try_into().unwrap(),
                    )
                    .unwrap()
                );
            } else {
                assert_eq!(binding, Err(HostWebRtcError::Transport));
                assert!(host.peer_binding().is_none());
            }
            host.close();
            assert!(host.peer_binding().is_none());
        }
    }

    #[test]
    fn an_offer_names_itself_in_at_most_64_bytes() {
        let now = Instant::now();
        let mut browser = Rtc::new(now);
        browser.add_local_candidate(candidate(40000)).unwrap();
        let mut changes = browser.sdp_api();
        changes.add_channel("mobile".to_owned());
        let offer = changes.apply().unwrap().0.to_sdp_string();
        let name = offer
            .lines()
            .find_map(|line| line.strip_prefix("a=ice-ufrag:"));
        let name = name.unwrap().to_owned();
        let given = format!("a=ice-ufrag:{name}\r\n");
        // A candidate under another name would be left out.
        let offer = offer.replace(&format!(" ufrag {name}"), "");
        for (len, fits) in [(4, true), (64, true), (65, false), (600, false)] {
            let named = format!("a=ice-ufrag:{}\r\n", "n".repeat(len));
            let for_the_media = offer.replace(&given, &named);
            let for_all = offer
                .replace(&given, "")
                .replace("m=application", &format!("{named}m=application"));
            for sdp in [for_the_media, for_all] {
                let id = Uuid::new_v4();
                let own = candidate(40001);
                match HostWebRtcPeer::accept_offer(host_identity(), id, &sdp, own, now) {
                    Ok((mut host, _)) => {
                        assert!(fits, "{len}");
                        // Up to the first check, which carries the name.
                        loop {
                            match host.poll_output().unwrap() {
                                Output::Transmit(_) => break,
                                Output::Timeout(next) => {
                                    assert!(next < now + Duration::from_secs(30));
                                    host.handle_input(Input::Timeout(next)).unwrap();
                                }
                                Output::Event(_) => {}
                            }
                        }
                    }
                    Err(error) => assert_eq!((error, fits), (HostWebRtcError::Offer, false)),
                }
            }
        }
    }

    #[test]
    fn rejects_bad_and_non_data_channel_offers() {
        let now = Instant::now();
        let mut browser = Rtc::new(now);
        let mut changes = browser.sdp_api();
        changes.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        let (offer, _) = changes.apply().unwrap();
        let media_offer = offer.to_sdp_string();
        let mut browser = Rtc::new(now);
        let mut changes = browser.sdp_api();
        changes.add_channel("mobile".to_owned());
        let (offer, _) = changes.apply().unwrap();
        let offer = offer.to_sdp_string();
        let missing_mid = offer
            .lines()
            .filter(|line| !line.starts_with("a=mid:"))
            .collect::<Vec<_>>()
            .join("\r\n");
        let trailing_garbage = format!("{offer}garbage");
        let application_line = offer.lines().find(|line| line.starts_with("m=")).unwrap();
        let unsupported_format =
            offer.replace(application_line, "m=application 9 UDP/DTLS/SCTP unknown");
        for sdp in [
            "not an offer",
            &media_offer,
            &missing_mid,
            &trailing_garbage,
            &unsupported_format,
        ] {
            assert!(matches!(
                HostWebRtcPeer::accept_offer(
                    host_identity(),
                    Uuid::new_v4(),
                    sdp,
                    candidate(40001),
                    now
                ),
                Err(HostWebRtcError::Offer)
            ));
        }
    }

    fn two_computers(now: Instant) -> (HostWebRtcPeer, HostWebRtcPeer) {
        let id = Uuid::new_v4();
        let (calling, offer) =
            HostWebRtcPeer::call(host_identity(), id, vec![candidate(5000)], now).unwrap();
        let (called, answer) = HostWebRtcPeer::accept_offer_at(
            host_identity(),
            id,
            &offer,
            vec![candidate(5001)],
            now,
        )
        .unwrap();
        (calling.answered(&answer, now).unwrap(), called)
    }

    /// Let both run until `done`, or for ten seconds of their clock.
    fn run_both(
        both: &mut [HostWebRtcPeer; 2],
        mut now: Instant,
        mut done: impl FnMut(&mut [HostWebRtcPeer; 2], usize, Event) -> bool,
    ) -> Result<bool, HostWebRtcError> {
        let end = now + Duration::from_secs(10);
        while now < end {
            let mut next = end;
            for side in 0..2 {
                loop {
                    match both[side].poll_output()? {
                        Output::Transmit(packet) => {
                            both[1 - side].handle_input(receive(now, &packet))?;
                        }
                        Output::Event(event) => {
                            if done(both, side, event) {
                                return Ok(true);
                            }
                        }
                        Output::Timeout(at) => {
                            next = next.min(at);
                            break;
                        }
                    }
                }
            }
            // test-hygiene: allow-short-duration a step of the made-up clock
            now = next.max(now + Duration::from_millis(1));
            for peer in both.iter_mut() {
                peer.handle_input(Input::Timeout(now))?;
            }
        }
        Ok(false)
    }

    #[test]
    fn a_computer_calls_another_one_and_both_can_speak() {
        let now = Instant::now();
        let mut both = two_computers(now).into();
        let mut open = [false; 2];
        let mut heard = [false; 2];
        let spoke = run_both(&mut both, now, |both, side, event| {
            match event {
                Event::ChannelOpen(..) => {
                    open[side] = true;
                    assert_eq!(both[side].try_send_text(["call", "answer"][side]), Ok(true));
                }
                Event::ChannelData(data) => {
                    assert_eq!(data.data, ["answer", "call"][side].as_bytes());
                    heard[side] = true;
                }
                _ => {}
            }
            heard == [true; 2]
        });
        assert_eq!((spoke, open), (Ok(true), [true; 2]));
        assert!(both.iter_mut().all(|peer| peer.peer_binding().is_some()));
    }

    #[test]
    fn a_caller_talks_only_with_the_certificate_in_the_answer() {
        let now = Instant::now();
        let id = Uuid::new_v4();
        let (calling, offer) =
            HostWebRtcPeer::call(host_identity(), id, vec![candidate(5000)], now).unwrap();
        let (called, answer) = HostWebRtcPeer::accept_offer_at(
            host_identity(),
            id,
            &offer,
            vec![candidate(5001)],
            now,
        )
        .unwrap();
        let shown = answer
            .lines()
            .find_map(|line| line.strip_prefix("a=fingerprint:sha-256 "))
            .unwrap();
        let other = answer.replace(shown, &["AB"; 32].join(":"));
        let mut both = [calling.answered(&other, now).unwrap(), called];

        let opened = run_both(&mut both, now, |_, side, event| {
            side == 0 && matches!(event, Event::ChannelOpen(..))
        });
        assert_ne!(opened, Ok(true));
        assert!(both[0].peer_binding().is_none());
    }

    #[test]
    fn a_call_takes_only_an_answer_of_one_data_channel() {
        let now = Instant::now();
        let call = || {
            HostWebRtcPeer::call(host_identity(), Uuid::new_v4(), vec![candidate(5000)], now)
                .unwrap()
        };
        let (_, offer) = call();
        let (_, answer) = HostWebRtcPeer::accept_offer_at(
            host_identity(),
            Uuid::new_v4(),
            &offer,
            vec![candidate(5001)],
            now,
        )
        .unwrap();
        let without_certificate: String = answer
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("a=fingerprint:"))
            .collect();
        let many = "a=candidate:1 1 udp 1 192.0.2.7 5000 typ host\r\n".repeat(MAX_CANDIDATES);
        for wrong in [
            String::new(),
            without_certificate,
            answer.replace("webrtc-datachannel", "other"),
            format!("{answer}{many}"),
        ] {
            let refused = call().0.answered(&wrong, now).err();
            assert_eq!(refused, Some(HostWebRtcError::Offer));
        }
        let nobody = HostWebRtcPeer::call(host_identity(), Uuid::new_v4(), vec![], now).err();
        assert_eq!(nobody, Some(HostWebRtcError::Candidate));
        let nil =
            HostWebRtcPeer::call(host_identity(), Uuid::nil(), vec![candidate(5000)], now).err();
        assert_eq!(nil, Some(HostWebRtcError::ConnectionId));
    }
}
