//! Which addresses the server serves, and which peers each listener accepts.

use std::net::{IpAddr, Ipv4Addr};

/// The class of a served address. A listener only answers peers of its own class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AddressKind {
    /// `100.64.0.0/10` (Tailscale's CGNAT range).
    Tailscale,
    /// `10.0.0.0/8`, `172.16.0.0/12` or `192.168.0.0/16`.
    Lan,
    /// `127.0.0.0/8`, served only when asked for (tests and local checks).
    Loopback,
}

impl AddressKind {
    /// The class of `ip`, or None for addresses the server never serves or answers.
    pub fn of(ip: IpAddr) -> Option<Self> {
        let v4 = match ip {
            IpAddr::V4(v4) => v4,
            // A dual-stack socket reports IPv4 peers as `::ffff:a.b.c.d`.
            IpAddr::V6(v6) => v6.to_ipv4_mapped()?,
        };
        let [a, b, ..] = v4.octets();
        if a == 100 && (64..128).contains(&b) {
            Some(Self::Tailscale)
        } else if a == 10 || (a == 172 && (16..32).contains(&b)) || (a == 192 && b == 168) {
            Some(Self::Lan)
        } else if a == 127 {
            Some(Self::Loopback)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tailscale => "tailscale",
            Self::Lan => "lan",
            Self::Loopback => "loopback",
        }
    }
}

/// True when `peer` may talk to a listener of class `kind`.
pub fn peer_allowed(kind: AddressKind, peer: IpAddr) -> bool {
    AddressKind::of(peer) == Some(kind)
}

/// True for Tailscale's IPv6 range `fd7a:115c:a1e0::/48`.
fn is_tailscale_v6(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        IpAddr::V4(_) => false,
    }
}

/// Picks the addresses to serve from (interface name, address) pairs. `100.64.0.0/10` is also carrier-grade NAT,
/// so it counts as Tailscale only on an interface that also has a Tailscale IPv6 address or is named Tailscale.
fn pick_addresses(list: &[(String, IpAddr)], lan: bool) -> Vec<(Ipv4Addr, AddressKind)> {
    let tailscale_iface = |name: &str| {
        name.to_ascii_lowercase().contains("tailscale")
            || list.iter().any(|(n, ip)| n == name && is_tailscale_v6(*ip))
    };
    let mut out = Vec::new();
    for (name, ip) in list {
        let IpAddr::V4(v4) = *ip else { continue };
        match AddressKind::of(*ip) {
            Some(AddressKind::Tailscale) if tailscale_iface(name) => {
                out.push((v4, AddressKind::Tailscale));
            }
            Some(AddressKind::Tailscale) => {
                tracing::debug!("remote: {v4} on {name} is carrier-grade NAT, not Tailscale");
            }
            Some(AddressKind::Lan) if lan => out.push((v4, AddressKind::Lan)),
            _ => {}
        }
    }
    out
}

/// The IPv4 interface addresses to serve: Tailscale always, LAN when `lan`, `127.0.0.1` when `loopback`.
pub fn wanted_addresses(
    interfaces: bool,
    lan: bool,
    loopback: bool,
) -> Vec<(Ipv4Addr, AddressKind)> {
    let mut out = Vec::new();
    if interfaces {
        match if_addrs::get_if_addrs() {
            Ok(list) => {
                let list: Vec<(String, IpAddr)> =
                    list.into_iter().map(|i| (i.name.clone(), i.ip())).collect();
                out = pick_addresses(&list, lan);
            }
            Err(err) => tracing::warn!("remote: cannot list interface addresses: {err}"),
        }
    }
    if loopback {
        out.push((Ipv4Addr::LOCALHOST, AddressKind::Loopback));
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(s: &str) -> Option<AddressKind> {
        AddressKind::of(s.parse().unwrap())
    }

    #[test]
    fn classifies_ranges() {
        assert_eq!(kind("100.64.0.1"), Some(AddressKind::Tailscale));
        assert_eq!(kind("100.127.255.255"), Some(AddressKind::Tailscale));
        assert_eq!(kind("100.63.255.255"), None);
        assert_eq!(kind("100.128.0.0"), None);
        assert_eq!(kind("10.1.2.3"), Some(AddressKind::Lan));
        assert_eq!(kind("172.16.0.1"), Some(AddressKind::Lan));
        assert_eq!(kind("172.31.255.1"), Some(AddressKind::Lan));
        assert_eq!(kind("172.32.0.1"), None);
        assert_eq!(kind("172.15.0.1"), None);
        assert_eq!(kind("192.168.1.10"), Some(AddressKind::Lan));
        assert_eq!(kind("192.169.1.10"), None);
        assert_eq!(kind("127.0.0.1"), Some(AddressKind::Loopback));
        assert_eq!(kind("8.8.8.8"), None);
        assert_eq!(kind("0.0.0.0"), None);
        assert_eq!(kind("169.254.1.1"), None);
        assert_eq!(kind("::1"), None);
        assert_eq!(kind("fd7a:115c:a1e0::1"), None);
        assert_eq!(kind("::ffff:100.100.1.1"), Some(AddressKind::Tailscale));
        assert_eq!(kind("::ffff:192.168.0.2"), Some(AddressKind::Lan));
    }

    #[test]
    fn peers_must_match_listener_class() {
        let ts: IpAddr = "100.100.1.1".parse().unwrap();
        let lan: IpAddr = "192.168.0.5".parse().unwrap();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let wan: IpAddr = "203.0.113.9".parse().unwrap();
        assert!(peer_allowed(AddressKind::Tailscale, ts));
        assert!(!peer_allowed(AddressKind::Tailscale, lan));
        assert!(!peer_allowed(AddressKind::Tailscale, lo));
        assert!(peer_allowed(AddressKind::Lan, lan));
        assert!(!peer_allowed(AddressKind::Lan, ts));
        assert!(!peer_allowed(AddressKind::Lan, wan));
        assert!(peer_allowed(AddressKind::Loopback, lo));
        assert!(!peer_allowed(AddressKind::Loopback, lan));
        assert!(!peer_allowed(AddressKind::Lan, wan));
    }

    #[test]
    fn cgnat_is_tailscale_only_on_a_tailscale_interface() {
        let l = |name: &str, ip: &str| (name.to_owned(), ip.parse::<IpAddr>().unwrap());
        let list = [
            l("Tailscale", "100.115.1.2"),
            l("utun4", "100.100.9.9"),
            l("utun4", "fd7a:115c:a1e0::1"),
            // A carrier's address on the mobile modem: not Tailscale.
            l("Cellular", "100.70.1.1"),
            l("Cellular", "fd00::1"),
            l("Ethernet", "192.168.1.5"),
        ];
        let ts = |v: &[(Ipv4Addr, AddressKind)]| {
            v.iter()
                .filter(|(_, k)| *k == AddressKind::Tailscale)
                .map(|(ip, _)| ip.to_string())
                .collect::<Vec<_>>()
        };
        let picked = pick_addresses(&list, false);
        assert_eq!(ts(&picked), ["100.115.1.2", "100.100.9.9"]);
        assert!(!picked.iter().any(|(_, k)| *k == AddressKind::Lan));
        assert!(
            pick_addresses(&list, true)
                .contains(&("192.168.1.5".parse().unwrap(), AddressKind::Lan))
        );
    }

    #[test]
    fn never_wants_unspecified() {
        for (ip, _) in wanted_addresses(false, true, true) {
            assert!(!ip.is_unspecified());
        }
    }
}
