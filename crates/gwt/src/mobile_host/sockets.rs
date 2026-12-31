//! The UDP sockets of one mobile connection and the addresses they are
//! reachable at (Issue #6476, FR-022).
//!
//! One socket per IP version, each bound to the address the system routes
//! through, so that every datagram's local address is a candidate the peer
//! was offered. A public STUN server only tells the address seen from outside
//! the router; it learns nothing else, and is optional.
//!
//! The IPv4 socket can be one fixed port instead, which the person lets through
//! their router ([`FixedUdp`]). All connections then share it. It is open only
//! while a phone that proved itself connects or is connected, and nobody else
//! gets an answer there.

use ring::rand::{SecureRandom as _, SystemRandom};
use std::{
    collections::{HashSet, VecDeque},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use str0m::Candidate;
use tokio::{net::UdpSocket, sync::Notify};

/// Free, account-less public STUN servers, asked in order.
pub const DEFAULT_STUN: &[&str] = &["stun.cloudflare.com:3478", "stun.l.google.com:19302"];

const STUN_COOKIE: [u8; 4] = 0x2112_A442_u32.to_be_bytes();
const STUN_RETRY: Duration = Duration::from_millis(300);
const STUN_TRIES: usize = 3;

/// Datagrams one connection may have waiting on the shared port.
const INBOX: usize = 256;
/// Addresses one connection may be sending to on the shared port.
const MAX_DESTINATIONS: usize = 64;

pub struct HostSockets(Vec<Lane>);

#[cfg(test)]
impl HostSockets {
    /// The same addresses, but they never take a datagram and never get one.
    pub(crate) fn stuck(&self) -> Self {
        let addresses = self.0.iter().map(|lane| lane.local_addr().unwrap());
        Self(addresses.map(Lane::Stuck).collect())
    }
}

impl From<UdpSocket> for HostSockets {
    fn from(socket: UdpSocket) -> Self {
        Self(vec![Lane::Own(socket)])
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// The one IPv4 port a person lets through their router.
#[derive(Default)]
pub struct FixedUdp {
    port: Mutex<Option<u16>>,
    open: Mutex<Weak<SharedPort>>,
    /// Seen from outside last, for when no STUN server answers.
    outside: Mutex<Option<IpAddr>>,
}

impl FixedUdp {
    pub fn new(port: Option<u16>) -> Self {
        Self {
            port: Mutex::new(port),
            ..Self::default()
        }
    }

    pub fn port(&self) -> Option<u16> {
        *locked(&self.port)
    }

    /// Counts from the next connection on.
    pub fn set_port(&self, port: Option<u16>) {
        *locked(&self.port) = port;
    }

    /// A lane on the port, which stays open as long as any lane lives.
    fn lane(self: &Arc<Self>, ip: IpAddr) -> Option<io::Result<Lane>> {
        let address = SocketAddr::new(ip, self.port()?);
        let mut open = locked(&self.open);
        let shared = open
            .upgrade()
            .filter(|shared| shared.socket.local_addr().is_ok_and(|now| now == address));
        let shared = match shared {
            Some(shared) => shared,
            None => match bind_now(address) {
                Ok(socket) => {
                    let shared = Arc::new(SharedPort {
                        socket,
                        inboxes: Mutex::default(),
                    });
                    *open = Arc::downgrade(&shared);
                    shared
                }
                Err(error) => return Some(Err(error)),
            },
        };
        let inbox = Arc::new(Inbox::default());
        let mut inboxes = locked(&shared.inboxes);
        inboxes.retain(|inbox| inbox.strong_count() > 0);
        inboxes.push(Arc::downgrade(&inbox));
        drop(inboxes);
        Some(Ok(Lane::Shared {
            port: shared,
            inbox,
            fixed: self.clone(),
        }))
    }
}

fn bind_now(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = std::net::UdpSocket::bind(address)?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket)
}

struct SharedPort {
    socket: UdpSocket,
    inboxes: Mutex<Vec<Weak<Inbox>>>,
}

#[derive(Default)]
struct Inbox {
    waiting: Mutex<VecDeque<(SocketAddr, Vec<u8>)>>,
    arrived: Notify,
    /// Where this connection sends. str0m sends only to addresses in the
    /// phone's signed offer and to senders that proved they know its key.
    destinations: Mutex<HashSet<SocketAddr>>,
}

impl Inbox {
    /// STUN names its connection inside, which that connection checks. Every
    /// other datagram counts only from an address the connection sends to.
    fn wants(&self, source: SocketAddr, datagram: &[u8]) -> bool {
        match datagram.first() {
            Some(0..=3) => true,
            Some(20..=63) => locked(&self.destinations).contains(&source),
            _ => false,
        }
    }
}

impl SharedPort {
    /// Hand a datagram to the other connections that want it, and say whether
    /// `mine` does.
    fn deliver(&self, mine: &Arc<Inbox>, source: SocketAddr, datagram: &[u8]) -> bool {
        for other in locked(&self.inboxes).iter().filter_map(Weak::upgrade) {
            if Arc::ptr_eq(&other, mine) || !other.wants(source, datagram) {
                continue;
            }
            let mut waiting = locked(&other.waiting);
            if waiting.len() < INBOX {
                waiting.push_back((source, datagram.to_vec()));
                other.arrived.notify_one();
            }
        }
        mine.wants(source, datagram)
    }
}

enum Lane {
    Own(UdpSocket),
    /// Any waiting connection reads the shared socket for all of them.
    Shared {
        port: Arc<SharedPort>,
        inbox: Arc<Inbox>,
        fixed: Arc<FixedUdp>,
    },
    #[cfg(test)]
    Stuck(SocketAddr),
}

impl Lane {
    fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Self::Own(socket) => socket.local_addr(),
            Self::Shared { port, .. } => port.socket.local_addr(),
            #[cfg(test)]
            Self::Stuck(local) => Ok(*local),
        }
    }

    async fn readable(&self) -> io::Result<()> {
        match self {
            Self::Own(socket) => socket.readable().await,
            Self::Shared { port, inbox, .. } => {
                if !locked(&inbox.waiting).is_empty() {
                    return Ok(());
                }
                tokio::select! {
                    ready = port.socket.readable() => ready,
                    () = inbox.arrived.notified() => Ok(()),
                }
            }
            #[cfg(test)]
            Self::Stuck(_) => std::future::pending().await,
        }
    }

    fn try_recv_from(&self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        match self {
            Self::Own(socket) => socket.try_recv_from(buffer),
            Self::Shared { port, inbox, .. } => {
                if let Some((source, datagram)) = locked(&inbox.waiting).pop_front() {
                    let len = datagram.len().min(buffer.len());
                    buffer[..len].copy_from_slice(&datagram[..len]);
                    return Ok((len, source));
                }
                // Bounded, so that a flood never holds the thread.
                for _ in 0..INBOX {
                    let (len, source) = port.socket.try_recv_from(buffer)?;
                    if port.deliver(inbox, source, &buffer[..len]) {
                        return Ok((len, source));
                    }
                }
                Err(io::ErrorKind::WouldBlock.into())
            }
            #[cfg(test)]
            Self::Stuck(_) => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    async fn send_to(&self, contents: &[u8], destination: SocketAddr) -> io::Result<usize> {
        match self {
            Self::Own(socket) => socket.send_to(contents, destination).await,
            Self::Shared { port, inbox, .. } => {
                {
                    let mut destinations = locked(&inbox.destinations);
                    if destinations.len() < MAX_DESTINATIONS {
                        destinations.insert(destination);
                    }
                }
                port.socket.send_to(contents, destination).await
            }
            #[cfg(test)]
            Self::Stuck(_) => std::future::pending().await,
        }
    }

    async fn recv_from(&self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        loop {
            self.readable().await?;
            match self.try_recv_from(buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    tokio::task::yield_now().await;
                }
                received => return received,
            }
        }
    }
}

/// The local address the system would use to reach the public Internet.
/// Connecting a UDP socket only consults the routing table; nothing is sent.
async fn routed_ip(probe: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = match probe {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(any).await.ok()?;
    socket.connect(probe).await.ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

impl HostSockets {
    /// Bind one socket for each IP version this PC can use now, the IPv4 one
    /// on the fixed port if there is one. Also why that port is not used.
    pub async fn bind_routed(fixed: &Arc<FixedUdp>) -> io::Result<(Self, Option<io::Error>)> {
        // Documentation addresses (RFC 5737, RFC 3849): never contacted.
        let probes = [
            SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9)),
            SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9)),
        ];
        let mut sockets = Vec::new();
        let mut problem = None;
        for probe in probes {
            let Some(ip) = routed_ip(probe).await else {
                continue;
            };
            match ip.is_ipv4().then(|| fixed.lane(ip)).flatten() {
                Some(Ok(lane)) => {
                    sockets.push(lane);
                    continue;
                }
                Some(Err(error)) => problem = Some(error),
                None => {}
            }
            if let Ok(socket) = UdpSocket::bind((ip, 0)).await {
                sockets.push(Lane::Own(socket));
            }
        }
        if sockets.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NetworkUnreachable,
                "this PC has no network route",
            ));
        }
        Ok((Self(sockets), problem))
    }

    /// Every address the peer may try: each socket's own, then the one the
    /// first answering STUN server saw for the IPv4 socket. A fixed port is
    /// also offered under its own number at the outside address, because the
    /// router lets that one through whatever number it shows the server.
    pub async fn candidates(&self, stun: &[String]) -> Vec<Candidate> {
        let mut candidates = Vec::new();
        for socket in &self.0 {
            let Ok(local) = socket.local_addr() else {
                continue;
            };
            candidates.extend(Candidate::host(local, "udp"));
            if local.is_ipv4() {
                let mapped = mapped_address(socket, stun).await;
                let mut outside = Vec::new();
                if let Lane::Shared { fixed, .. } = socket {
                    let mut last = locked(&fixed.outside);
                    *last = mapped.map(|mapped| mapped.ip()).or(*last);
                    outside.extend(last.map(|ip| SocketAddr::new(ip, local.port())));
                }
                outside.extend(mapped.filter(|mapped| !outside.contains(mapped)));
                for address in outside.into_iter().filter(|address| *address != local) {
                    candidates.extend(Candidate::server_reflexive(address, local, "udp"));
                }
            }
        }
        candidates
    }

    /// The next datagram with its source and the local address it arrived at.
    pub async fn recv_from(
        &self,
        buffer: &mut [u8],
    ) -> io::Result<(usize, SocketAddr, SocketAddr)> {
        loop {
            match self.0.as_slice() {
                [only] => only.readable().await?,
                [first, second] => tokio::select! {
                    ready = first.readable() => ready?,
                    ready = second.readable() => ready?,
                },
                _ => return Err(io::ErrorKind::NotConnected.into()),
            }
            for socket in &self.0 {
                match socket.try_recv_from(buffer) {
                    Ok((len, source)) => return Ok((len, source, socket.local_addr()?)),
                    // Windows reports an earlier send's ICMP refusal here.
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::ConnectionReset
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }

    /// Send from the socket that owns `source`. One unreachable candidate must
    /// not end the others, so a failed send counts as a lost datagram; the
    /// connection's own timeouts decide.
    pub async fn send(&self, source: SocketAddr, destination: SocketAddr, contents: &[u8]) {
        for socket in &self.0 {
            if socket.local_addr().is_ok_and(|local| local == source) {
                let _ = socket.send_to(contents, destination).await;
                return;
            }
        }
    }
}

async fn mapped_address(socket: &Lane, servers: &[String]) -> Option<SocketAddr> {
    for server in servers {
        let Ok(mut addresses) = tokio::net::lookup_host(server.as_str()).await else {
            continue;
        };
        let Some(address) = addresses.find(SocketAddr::is_ipv4) else {
            continue;
        };
        if let Some(mapped) = ask_stun(socket, address).await {
            return Some(mapped);
        }
    }
    None
}

/// The IPv4 XOR-MAPPED-ADDRESS of a binding success response. str0m's own
/// parser only takes ICE replies, which carry a MESSAGE-INTEGRITY attribute
/// that public servers do not send.
fn xor_mapped_v4(datagram: &[u8]) -> Option<SocketAddr> {
    if datagram.get(..2)? != [0x01, 0x01] {
        return None;
    }
    let mut attributes = datagram.get(20..)?;
    while let Some(head) = attributes.get(..4) {
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let value = attributes.get(4..4 + len)?;
        if let (0x0020, [_, 1, p0, p1, a, b, c, d]) = (kind, value) {
            let port = u16::from_be_bytes([p0 ^ STUN_COOKIE[0], p1 ^ STUN_COOKIE[1]]);
            let ip = Ipv4Addr::new(
                a ^ STUN_COOKIE[0],
                b ^ STUN_COOKIE[1],
                c ^ STUN_COOKIE[2],
                d ^ STUN_COOKIE[3],
            );
            return Some((ip, port).into());
        }
        attributes = attributes.get(4 + len.next_multiple_of(4)..)?;
    }
    None
}

/// One STUN binding exchange (RFC 8489) over the connection's own socket.
async fn ask_stun(socket: &Lane, server: SocketAddr) -> Option<SocketAddr> {
    let mut request = [0u8; 20];
    request[1] = 1; // Binding request, no attributes.
    request[4..8].copy_from_slice(&STUN_COOKIE);
    SystemRandom::new().fill(&mut request[8..]).ok()?;
    let mut buffer = [0u8; 1024];
    for _ in 0..STUN_TRIES {
        socket.send_to(&request, server).await.ok()?;
        let reply = tokio::time::timeout(STUN_RETRY, async {
            loop {
                let (len, source) = socket.recv_from(&mut buffer).await.ok()?;
                let datagram = &buffer[..len];
                if source == server && datagram.get(4..20) == Some(&request[4..20]) {
                    return xor_mapped_v4(datagram);
                }
            }
        })
        .await;
        if let Ok(mapped) = reply {
            return mapped;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn loopback() -> UdpSocket {
        UdpSocket::bind("127.0.0.1:0").await.unwrap()
    }

    /// Answers every binding request with a fixed outside address.
    async fn stun_server(mapped: SocketAddr) -> String {
        let socket = loopback().await;
        let address = socket.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let mut buffer = [0u8; 1024];
            loop {
                let (len, source) = socket.recv_from(&mut buffer).await.unwrap();
                // A forged reply from the right address but another exchange
                // must not be believed.
                let mut forged = buffer[..len].to_vec();
                forged[19] ^= 1;
                for (request, answer) in [
                    (forged, "203.0.113.99:9".parse().unwrap()),
                    (buffer[..len].to_vec(), mapped),
                ] {
                    let reply = xor_mapped_reply(&request, answer);
                    socket.send_to(&reply, source).await.unwrap();
                }
            }
        });
        address
    }

    fn xor_mapped_reply(request: &[u8], mapped: SocketAddr) -> Vec<u8> {
        let SocketAddr::V4(mapped) = mapped else {
            panic!("IPv4 fixture")
        };
        let mut reply = vec![0x01, 0x01, 0, 20];
        reply.extend_from_slice(&request[4..20]);
        // An unknown attribute whose value is padded comes first.
        reply.extend_from_slice(&[0x80, 0x22, 0, 3, b'a', b'b', b'c', 0]);
        reply.extend_from_slice(&[0x00, 0x20, 0, 8, 0, 1]);
        reply.extend_from_slice(&(mapped.port() ^ 0x2112).to_be_bytes());
        for (byte, mask) in mapped.ip().octets().into_iter().zip(STUN_COOKIE) {
            reply.push(byte ^ mask);
        }
        reply
    }

    #[tokio::test]
    async fn stun_adds_the_outside_address_and_its_absence_changes_nothing() {
        let sockets = HostSockets::from(loopback().await);
        let outside: SocketAddr = "203.0.113.7:4242".parse().unwrap();
        let server = stun_server(outside).await;
        let found = sockets.candidates(&[server]).await;
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].addr(), outside);
        // Nobody listens here: the local candidate alone remains.
        let silent = loopback().await.local_addr().unwrap().to_string();
        assert_eq!(sockets.candidates(&[silent]).await.len(), 1);
        assert_eq!(sockets.candidates(&[]).await.len(), 1);
    }

    #[tokio::test]
    async fn two_sockets_report_where_a_datagram_arrived_and_send_from_that_one() {
        let sockets = HostSockets(vec![
            Lane::Own(loopback().await),
            Lane::Own(loopback().await),
        ]);
        let peer = loopback().await;
        let mut buffer = [0u8; 64];
        for index in [1, 0] {
            let local = sockets.0[index].local_addr().unwrap();
            peer.send_to(b"ping", local).await.unwrap();
            let (len, source, arrived) = sockets.recv_from(&mut buffer).await.unwrap();
            assert_eq!(
                (&buffer[..len], source, arrived),
                (&b"ping"[..], peer.local_addr().unwrap(), local)
            );
            sockets.send(local, source, b"pong").await;
            assert_eq!(peer.recv_from(&mut buffer).await.unwrap(), (4, local));
        }
    }

    fn fixed() -> Arc<FixedUdp> {
        let port = loopback_port();
        Arc::new(FixedUdp::new(Some(port)))
    }

    fn loopback_port() -> u16 {
        let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    }

    fn lane(fixed: &Arc<FixedUdp>) -> io::Result<HostSockets> {
        let lane = fixed.lane(Ipv4Addr::LOCALHOST.into()).unwrap()?;
        Ok(HostSockets(vec![lane]))
    }

    async fn arrives(sockets: &HostSockets) -> Option<(Vec<u8>, SocketAddr)> {
        let mut buffer = [0u8; 64];
        // test-hygiene: allow-wall-clock-deadline Nothing announces that a datagram was dropped.
        let next = tokio::time::timeout(Duration::from_millis(200), sockets.recv_from(&mut buffer));
        let (len, source, _) = next.await.ok()?.unwrap();
        Some((buffer[..len].to_vec(), source))
    }

    #[tokio::test]
    async fn connections_share_the_fixed_port_and_each_hears_its_own_phone() {
        const STUN: &[u8] = &[0, 1, 0, 0];
        const DTLS: &[u8] = &[22, 254, 253];
        let fixed = fixed();
        let port = fixed.port().unwrap();
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let (first, second) = (lane(&fixed).unwrap(), lane(&fixed).unwrap());
        let (phone, other, stranger) = (loopback().await, loopback().await, loopback().await);
        let at = |socket: &UdpSocket| socket.local_addr().unwrap();
        first.send(address, at(&phone), b"to the phone").await;
        second.send(address, at(&other), b"to the other").await;

        phone.send_to(DTLS, address).await.unwrap();
        assert_eq!(arrives(&second).await, None);
        assert_eq!(arrives(&first).await, Some((DTLS.to_vec(), at(&phone))));
        other.send_to(DTLS, address).await.unwrap();
        assert_eq!(arrives(&first).await, None);
        assert_eq!(arrives(&second).await, Some((DTLS.to_vec(), at(&other))));

        // Nobody else is heard, except to say which connection it means.
        for datagram in [DTLS, b"\xffnoise".as_slice(), b"GET / HTTP/1.1"] {
            stranger.send_to(datagram, address).await.unwrap();
        }
        assert_eq!(arrives(&first).await, None);
        assert_eq!(arrives(&second).await, None);
        stranger.send_to(STUN, address).await.unwrap();
        assert_eq!(arrives(&first).await, Some((STUN.to_vec(), at(&stranger))));
        assert_eq!(arrives(&second).await, Some((STUN.to_vec(), at(&stranger))));

        // The port is open only while somebody uses it.
        drop(first);
        assert!(std::net::UdpSocket::bind(address).is_err());
        drop(second);
        let taken = std::net::UdpSocket::bind(address).unwrap();
        assert!(lane(&fixed).is_err());
        drop(taken);
        assert!(lane(&fixed).is_ok());
    }

    #[tokio::test]
    async fn a_connection_that_does_not_read_costs_no_more_than_its_inbox() {
        let fixed = fixed();
        let (reading, idle) = (lane(&fixed).unwrap(), lane(&fixed).unwrap());
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, fixed.port().unwrap()));
        let stranger = loopback().await;
        for _ in 0..INBOX * 2 {
            stranger.send_to(&[0, 1], address).await.unwrap();
            assert!(arrives(&reading).await.is_some());
        }
        let Lane::Shared { inbox, .. } = &idle.0[0] else {
            panic!("a shared lane")
        };
        assert_eq!(locked(&inbox.waiting).len(), INBOX);
    }

    #[tokio::test]
    async fn the_fixed_port_is_offered_at_the_outside_address_under_its_own_number() {
        let fixed = fixed();
        let port = fixed.port().unwrap();
        let sockets = lane(&fixed).unwrap();
        // This router shows the server another number.
        let server = stun_server("203.0.113.7:4242".parse().unwrap()).await;
        let own = SocketAddr::from(([203, 0, 113, 7], port));
        let addresses =
            |found: Vec<Candidate>| found.iter().map(Candidate::addr).collect::<Vec<_>>();
        let found = addresses(sockets.candidates(&[server]).await);
        assert_eq!(found[1..], [own, "203.0.113.7:4242".parse().unwrap()]);
        // No server answers the next time.
        assert_eq!(addresses(sockets.candidates(&[]).await)[1..], [own]);
        // Turned off, nothing is fixed any more.
        fixed.set_port(None);
        assert!(fixed.lane(Ipv4Addr::LOCALHOST.into()).is_none());
    }
}
