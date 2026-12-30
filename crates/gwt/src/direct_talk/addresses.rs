//! Where this computer sends datagrams because another computer named the
//! place. The person agreed to talk with that computer, not to knock at others
//! in its name.

use std::net::IpAddr;

use crate::mobile_host::handshake::{as_reached, only_addresses, worth_trying};

/// A gwt names its own addresses and how they look from outside.
const MOST_ADDRESSES: usize = 8;

/// The SDP of the other computer with only the addresses it may be at, for
/// this computer at `here`.
pub fn only_reachable(sdp: &str, here: &[IpAddr]) -> String {
    only_addresses(sdp, MOST_ADDRESSES, |ip, port| {
        worth_trying(ip, port) && may_be_there(as_reached(ip), here)
    })
}

fn may_be_there(ip: IpAddr, here: &[IpAddr]) -> bool {
    if here.contains(&ip) {
        return false;
    }
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, last] = ip.octets();
            // Also what a provider puts between its customers (RFC 6598).
            let private = ip.is_private() || (a == 100 && (64..128).contains(&b));
            let beside = |here: &IpAddr| match here {
                IpAddr::V4(here) => here.octets()[..3] == [a, b, c],
                IpAddr::V6(_) => false,
            };
            // The last ones stand for the whole network.
            !private || (!matches!(last, 0 | 255) && here.iter().any(beside))
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            let beside = |here: &IpAddr| match here {
                IpAddr::V6(here) => here.segments()[..4] == segments[..4],
                IpAddr::V4(_) => false,
            };
            match segments {
                // Tunnels, with an IPv4 address of its choice inside.
                [0x2002, ..] | [0x2001, 0, ..] => false,
                [0x2000..=0x3fff, ..] => true,
                _ => ip.is_unique_local() && here.iter().any(beside),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(ip: &str, port: u16, protocol: &str) -> String {
        format!("a=candidate:1 1 {protocol} 1677729535 {ip} {port} typ host\r\n")
    }

    fn here() -> Vec<IpAddr> {
        ["192.168.1.20", "fd00:1:2:3::20", "2001:db8::20"]
            .map(|ip| ip.parse().unwrap())
            .into()
    }

    #[test]
    fn it_tries_the_outside_and_its_own_network() {
        for ip in [
            "203.0.113.7",
            "2001:db8::7",
            "192.168.1.7",
            "fd00:1:2:3::7",
            "::ffff:203.0.113.7",
        ] {
            let sdp = line(ip, 54400, "udp");
            assert_eq!(only_reachable(&sdp, &here()), sdp, "{ip}");
        }
    }

    #[test]
    fn it_does_not_knock_at_others_in_the_name_of_the_caller() {
        for (ip, port, protocol) in [
            // Other networks behind the same router, and this computer.
            ("192.168.2.7", 54400, "udp"),
            ("10.0.0.5", 54400, "udp"),
            ("172.16.0.5", 54400, "udp"),
            ("100.64.0.5", 54400, "udp"),
            ("fd00:1:2:4::7", 54400, "udp"),
            ("192.168.1.20", 54400, "udp"),
            ("2001:db8::20", 54400, "udp"),
            // Everybody in the network.
            ("192.168.1.255", 54400, "udp"),
            ("192.168.1.0", 54400, "udp"),
            ("255.255.255.255", 54400, "udp"),
            ("224.0.0.251", 5353, "udp"),
            ("ff02::fb", 5353, "udp"),
            // This computer, and services of a cloud.
            ("127.0.0.1", 54400, "udp"),
            ("::1", 54400, "udp"),
            ("0.0.0.0", 54400, "udp"),
            ("169.254.169.254", 54400, "udp"),
            ("fe80::7", 54400, "udp"),
            // The same, written as another address.
            ("::ffff:10.0.0.5", 54400, "udp"),
            ("::ffff:127.0.0.1", 54400, "udp"),
            ("::10.0.0.5", 54400, "udp"),
            ("64:ff9b::a00:5", 54400, "udp"),
            ("2002:a00:5::1", 54400, "udp"),
            ("2001:0:a00:5::1", 54400, "udp"),
            ("fec0::7", 54400, "udp"),
            // No datagram, a known service, and a name.
            ("203.0.113.7", 54400, "tcp"),
            ("203.0.113.7", 53, "udp"),
            ("intranet.example", 54400, "udp"),
        ] {
            let sdp = line(ip, port, protocol);
            assert_eq!(only_reachable(&sdp, &here()), "", "{ip}");
        }
    }

    #[test]
    fn it_tries_a_few_only() {
        let many: String = (0..20)
            .map(|n| line("203.0.113.7", 2000 + n, "udp"))
            .collect();
        let kept = only_reachable(&many, &here());
        assert_eq!(kept.lines().count(), MOST_ADDRESSES);
        assert!(many.starts_with(&kept));
    }
}
