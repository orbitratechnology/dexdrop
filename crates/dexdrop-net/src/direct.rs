//! The direct link (docs/CONNECTIVITY.md 4.3): one device hosts a Wi-Fi
//! network for one transfer (an Android Wi-Fi Direct group, a Windows or
//! Linux access point), and a device with no network in common joins it
//! with the credentials its invitation carries. Then TCP and TLS run as on
//! any network: the device that joins still proves who it is.
//!
//! Each platform implements [`DirectLink`]; the engine owns it as it owns
//! discovery (`EngineConfig::direct_link`). Its calls block, so the engine
//! makes them on blocking threads. [`Loopback`] stands in for a radio in
//! tests.

use std::{
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

pub use dexdrop_core::invitation::{Band, DirectHint};

#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(target_os = "android")]
pub use android::AndroidLink;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::NetworkManagerLink;
#[cfg(any(windows, test))]
mod win;
#[cfg(windows)]
pub use win::WindowsLink;
#[cfg(any(target_os = "macos", target_os = "ios", test))]
mod apple;
#[cfg(target_os = "ios")]
pub use apple::IosLink;
#[cfg(target_os = "macos")]
pub use apple::MacLink;
#[cfg(target_os = "macos")]
pub(crate) use apple::wifi_device;

/// This platform's direct link, if it has one yet (docs/CONNECTIVITY.md
/// 4.3, phases): Android's from the app's Java VM on; NetworkManager's on
/// Linux and the Wi-Fi Direct publisher and WLAN API on Windows (each
/// offered only where it finds a Wi-Fi device); on a Mac and an iPhone,
/// joining only.
pub fn platform() -> Option<std::sync::Arc<dyn DirectLink>> {
    #[cfg(target_os = "android")]
    if crate::jvm::has_context() {
        return Some(std::sync::Arc::new(AndroidLink::default()));
    }
    #[cfg(target_os = "linux")]
    return Some(std::sync::Arc::new(NetworkManagerLink::default()));
    #[cfg(windows)]
    return Some(std::sync::Arc::new(WindowsLink::default()));
    #[cfg(target_os = "macos")]
    return Some(std::sync::Arc::new(MacLink::new()));
    #[cfg(target_os = "ios")]
    return Some(std::sync::Arc::new(IosLink));
    #[allow(unreachable_code)]
    None
}

/// A platform's way of hosting and joining a network for one transfer.
pub trait DirectLink: Send + Sync + std::fmt::Debug + 'static {
    /// This device can host a network others join.
    fn can_host(&self) -> bool;
    /// This device can join a network another device hosts.
    fn can_join(&self) -> bool;
    /// Hosts a network with credentials chosen for it; returns once it is
    /// up, or why it could not start (in words for the user).
    fn host(&self) -> Result<Hosted, String>;
    /// Stops hosting.
    fn stop(&self);
    /// Joins the network `hint` names; returns once joined. Dropping what
    /// it returns leaves the network. A hint whose band is
    /// [`Band::Aware`] is a Wi-Fi Aware service to find and connect to.
    fn join(&self, hint: &DirectHint) -> Result<Box<dyn Joined>, String>;
    /// This device can host and join Wi-Fi Aware data paths (Android 10+
    /// with the hardware): no access point, no system prompt, and both
    /// keep their Wi-Fi network.
    fn can_aware(&self) -> bool {
        false
    }
    /// Publishes a Wi-Fi Aware service for one transfer, which a device
    /// that can join one connects to (`Band::Aware`).
    fn host_aware(&self) -> Result<Hosted, String> {
        Err("This device has no Wi-Fi Aware.".into())
    }
    /// Why this device cannot host or join, in words for the diagnostics
    /// (no Wi-Fi adapter, its service not running), when the platform
    /// knows.
    fn unavailable(&self) -> Option<String> {
        None
    }
}

/// A network this device hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hosted {
    pub ssid: String,
    pub passphrase: String,
    pub band: Band,
    /// This device's address on it.
    pub ip: IpAddr,
    /// Its prefix length: the addresses of the devices that join.
    pub prefix: u8,
}

impl Hosted {
    /// Whether `ip` is on this network: a device that joined it.
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.ip, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let bits = u32::from(self.prefix.min(32));
                let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let bits = u32::from(self.prefix.min(128));
                let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// A network this device joined. Sockets to the host go through
/// [`Joined::prepare`]: where the system keeps a joined network apart
/// (Android binds sockets to it), that is where they are bound.
pub trait Joined: Send + Sync {
    fn prepare(&self, socket: &socket2::Socket) -> io::Result<()> {
        let _ = socket;
        Ok(())
    }
    /// The host's address at `port`, where the network told it rather
    /// than the hint (a Wi-Fi Aware peer's link-local address).
    fn host(&self, port: u16) -> Option<std::net::SocketAddr> {
        let _ = port;
        None
    }
}

/// Which Wi-Fi network this device has joined for transfers: one at a
/// time, since a phone or a computer is on one network (a second join
/// would take the first transfer's away). Transfers to devices on the same
/// network share it; one to another network waits its turn. Wi-Fi Aware
/// data paths need none: several can be up at once.
#[derive(Default)]
pub(crate) struct Turns {
    /// The network's name and how many transfers hold it.
    held: Mutex<Option<(String, usize)>>,
    free: tokio::sync::Notify,
}

/// A turn on a network, given back when dropped.
pub(crate) struct Turn {
    turns: std::sync::Arc<Turns>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut held = self.turns.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, n)) = held.as_mut() {
            *n -= 1;
            if *n == 0 {
                *held = None;
                self.turns.free.notify_waiters();
            }
        }
    }
}

impl Turns {
    /// A turn on network `ssid`, waiting up to `wait` for another network's
    /// transfers to finish; `None` if they did not.
    pub(crate) async fn take(
        self: &std::sync::Arc<Self>,
        ssid: &str,
        wait: std::time::Duration,
    ) -> Option<Turn> {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let freed = self.free.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let taken = {
                let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
                match held.as_mut() {
                    None => {
                        *held = Some((ssid.to_owned(), 1));
                        true
                    }
                    Some((name, n)) if name == ssid => {
                        *n += 1;
                        true
                    }
                    Some(_) => false,
                }
            };
            if taken {
                return Some(Turn {
                    turns: self.clone(),
                });
            }
            tokio::time::timeout_at(until, freed).await.ok()?;
        }
    }
}

/// A joined network and the turn it holds (given back with it).
pub(crate) struct TurnJoined {
    pub joined: Box<dyn Joined>,
    /// Held, not read: dropped with the network.
    #[allow(dead_code)]
    pub turn: Option<Turn>,
}

impl Joined for TurnJoined {
    fn prepare(&self, socket: &socket2::Socket) -> io::Result<()> {
        self.joined.prepare(socket)
    }

    fn host(&self, port: u16) -> Option<std::net::SocketAddr> {
        self.joined.host(port)
    }
}

#[cfg(test)]
mod turn_tests {
    use super::Turns;
    use std::{sync::Arc, time::Duration};

    /// Transfers to one network share it; another network waits until
    /// the last of them gives it back, or gives up.
    #[tokio::test]
    async fn one_network_at_a_time() {
        let turns = Arc::new(Turns::default());
        let a = turns.take("DIRECT-a", Duration::ZERO).await.unwrap();
        let a2 = turns.take("DIRECT-a", Duration::ZERO).await.unwrap();
        assert!(
            turns
                .take("DIRECT-b", Duration::from_millis(50))
                .await
                .is_none()
        );
        drop(a);
        let waiting = tokio::spawn({
            let turns = turns.clone();
            async move {
                turns
                    .take("DIRECT-b", Duration::from_secs(10))
                    .await
                    .is_some()
            }
        });
        tokio::task::yield_now().await;
        drop(a2);
        assert!(waiting.await.unwrap());
    }
}

/// Whether `ip` is on the same /24 as `host`: this device has an address
/// on the network it joined (the host's DHCP answered).
#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "ios", test)),
    allow(dead_code)
)]
pub(crate) fn same_network(ip: Ipv4Addr, host: IpAddr) -> bool {
    match host {
        IpAddr::V4(host) => ip.octets()[..3] == host.octets()[..3],
        IpAddr::V6(_) => false,
    }
}

/// Credentials for a new network: a Wi-Fi Direct name (Android requires the
/// `DIRECT-xy-` start) and a 16-character passphrase, both random.
pub fn new_credentials() -> (String, String) {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let pick = |bytes: &[u8]| -> String {
        bytes
            .iter()
            .map(|b| ALPHABET[(b & 31) as usize] as char)
            .collect()
    };
    let tag = pick(&dexdrop_core::random_bytes::<2>());
    let passphrase = pick(&dexdrop_core::random_bytes::<16>());
    (format!("DIRECT-{tag}-DexDrop"), passphrase)
}

/// Credentials for a Wi-Fi Aware service: its name (`DexDrop-` and two
/// random characters; Aware's names allow letters, digits, `-` and `.`)
/// and a 16-character passphrase.
pub fn new_aware_credentials() -> (String, String) {
    let (ssid, passphrase) = new_credentials();
    let tag = &ssid["DIRECT-".len().."DIRECT-".len() + 2];
    (format!("DexDrop-{tag}"), passphrase)
}

/// A direct link over loopback, for tests (and the app's headless tests,
/// `DEXDROP_DIRECT_LINK=loopback`): hosting "starts" a network at
/// 127.0.0.1/8, and joining any valid hint succeeds. It counts what it was
/// asked to do.
#[derive(Debug, Default)]
pub struct Loopback {
    pub hosts: AtomicUsize,
    pub stops: AtomicUsize,
    pub joins: AtomicUsize,
    /// When set, hosting fails with this reason.
    pub refuse_host: Mutex<Option<String>>,
    /// It joins but cannot host (as an iPhone or a Mac).
    pub joins_only: std::sync::atomic::AtomicBool,
    /// It can do Wi-Fi Aware too; `aware_hosts` counts those hosted.
    pub aware: std::sync::atomic::AtomicBool,
    pub aware_hosts: AtomicUsize,
    /// When set, hosting over Wi-Fi Aware fails with this reason (as when
    /// a phone's Aware will not publish).
    pub refuse_aware: Mutex<Option<String>>,
    /// Hosting takes this long (as a phone waiting on its Wi-Fi panel).
    pub host_delay: Mutex<Option<std::time::Duration>>,
    /// The next this many dials over a link it joined fail (as a data path
    /// just up whose address is still being checked).
    pub refuse_dials: std::sync::Arc<AtomicUsize>,
}

impl DirectLink for Loopback {
    fn can_host(&self) -> bool {
        !self.joins_only.load(Ordering::SeqCst)
    }

    fn can_join(&self) -> bool {
        true
    }

    fn host(&self) -> Result<Hosted, String> {
        if let Some(why) = self
            .refuse_host
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(why);
        }
        let delay = *self.host_delay.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        self.hosts.fetch_add(1, Ordering::SeqCst);
        let (ssid, passphrase) = new_credentials();
        Ok(Hosted {
            ssid,
            passphrase,
            band: Band::Ghz5,
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            prefix: 8,
        })
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }

    fn can_aware(&self) -> bool {
        self.aware.load(Ordering::SeqCst)
    }

    fn host_aware(&self) -> Result<Hosted, String> {
        if !self.can_aware() {
            return Err("This device has no Wi-Fi Aware.".into());
        }
        if let Some(why) = self
            .refuse_aware
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(why);
        }
        self.aware_hosts.fetch_add(1, Ordering::SeqCst);
        let (ssid, passphrase) = new_aware_credentials();
        Ok(Hosted {
            ssid,
            passphrase,
            band: Band::Aware,
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            prefix: 8,
        })
    }

    fn join(&self, hint: &DirectHint) -> Result<Box<dyn Joined>, String> {
        if !hint.is_valid() {
            return Err("The direct link's credentials are not valid.".into());
        }
        self.joins.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(LoopbackJoined {
            refuse_dials: self.refuse_dials.clone(),
        }))
    }
}

struct LoopbackJoined {
    refuse_dials: std::sync::Arc<AtomicUsize>,
}

impl Joined for LoopbackJoined {
    fn prepare(&self, _socket: &socket2::Socket) -> io::Result<()> {
        let mut left = self.refuse_dials.load(Ordering::SeqCst);
        while left > 0 {
            match self.refuse_dials.compare_exchange(
                left,
                left - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrNotAvailable,
                        "the link's address is not ready",
                    ));
                }
                Err(now) => left = now,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn credentials_make_a_joinable_network() {
        let (ssid, passphrase) = new_credentials();
        assert!(ssid.starts_with("DIRECT-") && ssid.ends_with("-DexDrop"));
        let hint = DirectHint {
            ssid,
            passphrase,
            band: Band::Ghz5,
            host: "192.168.49.1:1".parse().unwrap(),
        };
        assert!(hint.is_valid());
        assert_ne!(new_credentials(), new_credentials());
        let (service, passphrase) = new_aware_credentials();
        assert!(
            service.starts_with("DexDrop-") && service.len() == 10,
            "{service}"
        );
        assert!(
            service
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        assert_eq!(passphrase.len(), 16);
    }

    /// A Wi-Fi Direct group's devices (192.168.49.0/24) are on it; others,
    /// and the other address family, are not.
    #[test]
    fn an_address_on_the_hosts_network() {
        let host: IpAddr = "192.168.49.1".parse().unwrap();
        assert!(same_network("192.168.49.23".parse().unwrap(), host));
        assert!(!same_network("192.168.1.23".parse().unwrap(), host));
        assert!(!same_network(
            "192.168.49.23".parse().unwrap(),
            "fe80::1".parse().unwrap()
        ));
    }

    #[test]
    fn a_hosted_network_holds_its_subnet() {
        let group = Hosted {
            ssid: "DIRECT-k7-DexDrop".into(),
            passphrase: "QX9MK7P2RT4VQX9M".into(),
            band: Band::Ghz5,
            ip: IpAddr::V4(Ipv4Addr::new(192, 168, 49, 1)),
            prefix: 24,
        };
        assert!(group.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 49, 23))));
        // A dual-stack listener sees IPv4 peers as ::ffff:a.b.c.d.
        assert!(group.contains(IpAddr::V6(Ipv4Addr::new(192, 168, 49, 23).to_ipv6_mapped())));
        assert!(!group.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 23))));
        assert!(!group.contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    }
}
