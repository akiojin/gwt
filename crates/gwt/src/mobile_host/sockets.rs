//! The UDP sockets of one mobile connection and the addresses they are
//! reachable at (Issue #6476, FR-022).
//!
//! One socket per IP version, each bound to the address the system routes
//! through, so that every datagram's local address is a candidate the peer
//! was offered. A public STUN server only tells the address seen from outside
//! the router; it learns nothing else, and is optional.

use ring::rand::{SecureRandom as _, SystemRandom};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use str0m::Candidate;
use tokio::net::UdpSocket;

/// Free, account-less public STUN servers, asked in order.
pub const DEFAULT_STUN: &[&str] = &["stun.cloudflare.com:3478", "stun.l.google.com:19302"];

const STUN_COOKIE: [u8; 4] = 0x2112_A442_u32.to_be_bytes();
const STUN_RETRY: Duration = Duration::from_millis(300);
const STUN_TRIES: usize = 3;

pub struct HostSockets(Vec<UdpSocket>);

impl From<UdpSocket> for HostSockets {
    fn from(socket: UdpSocket) -> Self {
        Self(vec![socket])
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
    /// Bind one socket for each IP version this PC can use now.
    pub async fn bind_routed() -> io::Result<Self> {
        // Documentation addresses (RFC 5737, RFC 3849): never contacted.
        let probes = [
            SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9)),
            SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9)),
        ];
        let mut sockets = Vec::new();
        for probe in probes {
            if let Some(ip) = routed_ip(probe).await {
                if let Ok(socket) = UdpSocket::bind((ip, 0)).await {
                    sockets.push(socket);
                }
            }
        }
        if sockets.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NetworkUnreachable,
                "this PC has no network route",
            ));
        }
        Ok(Self(sockets))
    }

    /// Every address the peer may try: each socket's own, then the one the
    /// first answering STUN server saw for the IPv4 socket.
    pub async fn candidates(&self, stun: &[String]) -> Vec<Candidate> {
        let mut candidates = Vec::new();
        for socket in &self.0 {
            let Ok(local) = socket.local_addr() else {
                continue;
            };
            candidates.extend(Candidate::host(local, "udp"));
            if local.is_ipv4() {
                if let Some(mapped) = mapped_address(socket, stun).await {
                    if mapped != local {
                        candidates.extend(Candidate::server_reflexive(mapped, local, "udp"));
                    }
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

async fn mapped_address(socket: &UdpSocket, servers: &[String]) -> Option<SocketAddr> {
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
async fn ask_stun(socket: &UdpSocket, server: SocketAddr) -> Option<SocketAddr> {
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
        let sockets = HostSockets(vec![loopback().await, loopback().await]);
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
}
