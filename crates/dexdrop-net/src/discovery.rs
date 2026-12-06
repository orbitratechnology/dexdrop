//! Nearby-device discovery over DNS-SD / mDNS (FR-010 – FR-013).
//!
//! Every instance advertises one fixed service type,
//! [`dexdrop_core::SERVICE_TYPE`], with a TXT record holding only what a
//! session needs: protocol version, peer ID, display name, platform and
//! whether a pairing code is open. File names and account names are never
//! advertised.
//!
//! Two adapters implement the same [`DiscoveryEvent`] contract:
//!
//! - Apple platforms (macOS, iOS devices) use the system's DNS-SD service,
//!   mDNSResponder, through the `dns_sd` C API (`bonjour`). On a Mac a
//!   second responder cannot share the mDNS port with the system's, and iOS
//!   apps get local-network discovery only through the system's service
//!   (`NSBonjourServices` and the user's local-network permission).
//! - Android uses the system's `NsdManager` through a small Java bridge
//!   (`nsd`): apps cannot hold the multicast lock mdns-sd would need there.
//! - Everywhere else, and in the iOS Simulator, the pure-Rust `mdns-sd`
//!   responder (`mdns`), which is also Android's fallback.

use std::net::{IpAddr, SocketAddr};

use dexdrop_core::{PeerId, protocol::PROTOCOL_VERSION};

// Apple devices and Macs use Bonjour. The iOS Simulator uses mdns-sd: the
// Mac's mDNSResponder applies its local-network trust check to simulator
// apps and, on CI, cannot read their bundle record, so it ignores them.
#[cfg(any(
    all(
        target_vendor = "apple",
        not(all(target_os = "ios", target_abi = "sim"))
    ),
    dexdrop_check_bonjour
))]
pub mod bonjour;
#[cfg(any(
    not(target_vendor = "apple"),
    all(target_os = "ios", target_abi = "sim")
))]
pub mod mdns;

#[cfg(any(target_os = "android", test))]
pub mod nsd;

#[cfg(all(
    target_vendor = "apple",
    not(all(target_os = "ios", target_abi = "sim"))
))]
pub use bonjour::Discovery;
#[cfg(any(
    all(not(target_vendor = "apple"), not(target_os = "android")),
    all(target_os = "ios", target_abi = "sim")
))]
pub use mdns::Discovery;
#[cfg(target_os = "android")]
pub use nsd::Discovery;

/// A device found nearby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovered {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub addrs: Vec<SocketAddr>,
    /// The device shows a pairing code right now.
    pub code_open: bool,
    pub avatar: Option<String>,
}

/// What discovery reports.
#[derive(Clone, Debug)]
pub enum DiscoveryEvent {
    Found(Discovered),
    Lost(PeerId),
    /// Discovery could not start or stopped working.
    Unavailable(String),
}

/// What this device advertises.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advertisement {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub port: u16,
    pub code_open: bool,
    pub avatar: Option<String>,
}

/// The TXT record entries this device advertises.
pub(crate) fn txt_entries(ad: &Advertisement) -> Vec<(&'static str, String)> {
    let mut entries = vec![
        ("v", PROTOCOL_VERSION.to_string()),
        ("id", ad.peer_id.to_string()),
        ("n", ad.name.clone()),
        ("p", ad.platform.clone()),
        ("c", if ad.code_open { "1" } else { "0" }.to_owned()),
    ];
    if let Some(avatar) = &ad.avatar {
        entries.push(("a", avatar.clone()));
    }
    entries
}

/// The instance name this device registers under.
pub(crate) fn instance_name(peer_id: &PeerId) -> String {
    format!("dexdrop-{}", &peer_id.to_string()[..16])
}

/// What a TXT record says about a device, before its addresses are known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerTxt {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub code_open: bool,
    pub avatar: Option<String>,
}

/// Reads a TXT record through `get`; `None` for anything not ours.
pub(crate) fn parse_txt(get: impl Fn(&str) -> Option<String>) -> Option<PeerTxt> {
    let version: u16 = get("v")?.parse().ok()?;
    if version == 0 {
        return None;
    }
    let peer_id: PeerId = get("id")?.parse().ok()?;
    let name = get("n")
        .unwrap_or_else(|| "Unknown device".into())
        .chars()
        .take(64)
        .collect();
    let platform = get("p").unwrap_or_default().chars().take(16).collect();
    let code_open = get("c").as_deref() == Some("1");
    let avatar = dexdrop_core::avatar::Avatar::clean(get("a").as_deref());
    Some(PeerTxt {
        peer_id,
        name,
        platform,
        code_open,
        avatar,
    })
}

/// A found device from its TXT record and addresses: IPv4 first, since
/// link-local IPv6 needs scope IDs that are easy to get wrong.
pub(crate) fn discovered(txt: PeerTxt, mut addrs: Vec<SocketAddr>) -> Option<Discovered> {
    addrs.retain(|a| !a.ip().is_unspecified());
    addrs.sort_by_key(|a| (a.is_ipv6(), a.ip().is_loopback()));
    addrs.dedup();
    if addrs.is_empty() {
        return None;
    }
    Some(Discovered {
        peer_id: txt.peer_id,
        name: txt.name,
        platform: txt.platform,
        addrs,
        code_open: txt.code_open,
        avatar: txt.avatar,
    })
}

/// This device's LAN addresses: up, not loopback, IPv4 and global IPv6,
/// the likeliest to reach another device first ([`rank`]): invitations
/// carry the first few, so a VPN's, Docker's or a virtual machine's
/// address must not push the Wi-Fi's out.
pub fn local_addrs() -> Vec<IpAddr> {
    let primary = primary_addr();
    let mut out: Vec<(u8, IpAddr)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback() && !link_interface(&i.name))
        .map(|i| (rank(&i.name, i.ip(), primary), i.ip()))
        .filter(|(_, ip)| match ip {
            IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_unspecified(),
            IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80 && !v6.is_unspecified(),
        })
        .collect();
    out.sort();
    let mut addrs: Vec<IpAddr> = out.into_iter().map(|(_, ip)| ip).collect();
    addrs.dedup();
    addrs
}

/// An interface of a network made for one transfer: Android's Wi-Fi
/// Direct group (`p2p-wlan0-0`, `p2p0`) or Wi-Fi Aware data path
/// (`aware_data0`, `nan0`). Its address is reached only through that link,
/// whose own invitation carries it: in a QR code or a code's advertisement
/// it sent senders to an address that answers no one, or another device
/// (Android numbers every group 192.168.49.x).
pub(crate) fn link_interface(name: &str) -> bool {
    ["p2p", "aware", "nan"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Whether interface number `index` (an IPv6 address's scope) is one of
/// the links a phone makes for one transfer ([`link_interface`]).
pub(crate) fn link_interface_index(index: u32) -> bool {
    index != 0
        && if_addrs::get_if_addrs()
            .unwrap_or_default()
            .iter()
            .any(|i| i.index == Some(index) && link_interface(&i.name))
}

/// The address this device's default route leaves from: a UDP socket
/// "connected" to a public address picks it, sending nothing.
fn primary_addr() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Where an interface's address goes in [`local_addrs`] (lower first): the
/// default route's, other IPv4, IPv6, and last what other devices nearby
/// rarely reach (a VPN, a container bridge, a virtual machine's adapter,
/// carrier-grade NAT such as Tailscale's 100.64/10).
fn rank(interface: &str, ip: IpAddr, primary: Option<IpAddr>) -> u8 {
    const VIRTUAL: [&str; 14] = [
        "docker",
        "br-",
        "veth",
        "virbr",
        "vethernet",
        "vbox",
        "vmnet",
        "utun",
        "tun",
        "tap",
        "wg",
        "tailscale",
        "zt",
        "ipsec",
    ];
    let name = interface.to_ascii_lowercase();
    let virtual_ = VIRTUAL.iter().any(|v| name.starts_with(v))
        || name.contains("virtual")
        || matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]));
    match () {
        _ if Some(ip) == primary && !virtual_ => 0,
        _ if virtual_ => 3,
        _ if ip.is_ipv4() => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod rank_tests {
    use super::{link_interface, rank};
    use std::net::IpAddr;

    /// A Wi-Fi Direct group's or Wi-Fi Aware data path's interface is not
    /// one of the device's own networks; Wi-Fi and Ethernet are.
    #[test]
    fn links_made_for_one_transfer_are_not_the_devices_networks() {
        for name in ["p2p-wlan0-0", "p2p0", "aware_data0", "nan0"] {
            assert!(link_interface(name), "{name}");
        }
        for name in ["wlan0", "eth0", "en0", "rmnet_data0", "Wi-Fi"] {
            assert!(!link_interface(name), "{name}");
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// The Wi-Fi's address comes before a VPN's, Docker's or a virtual
    /// machine's, whatever order the system lists them in.
    #[test]
    fn the_default_route_first_virtual_interfaces_last() {
        let wifi = ip("192.168.1.20");
        assert_eq!(rank("wlan0", wifi, Some(wifi)), 0);
        assert_eq!(rank("en1", ip("10.0.0.5"), Some(wifi)), 1);
        assert_eq!(rank("en0", ip("2001:db8::5"), Some(wifi)), 2);
        for (name, addr) in [
            ("docker0", "172.17.0.1"),
            ("br-1a2b", "172.18.0.1"),
            ("vEthernet (WSL)", "172.29.0.1"),
            ("VirtualBox Host-Only Network", "192.168.56.1"),
            ("utun3", "10.8.0.2"),
            ("tailscale0", "100.101.1.2"),
            ("Ethernet 3", "100.64.0.7"),
        ] {
            assert_eq!(rank(name, ip(addr), Some(wifi)), 3, "{name}");
        }
        // A VPN that holds the default route still goes last.
        let vpn = ip("10.8.0.2");
        assert_eq!(rank("utun3", vpn, Some(vpn)), 3);
    }
}
