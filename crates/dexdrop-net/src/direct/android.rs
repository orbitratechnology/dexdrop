//! Android's direct link: a Wi-Fi Direct group this phone hosts (5 GHz,
//! then 2.4 GHz when 5 GHz is refused), and a network another device
//! hosts joined with `WifiNetworkSpecifier` (Android 10+); and Wi-Fi Aware
//! between two phones that have it (a service published for one transfer,
//! a data path to it, no prompt), through
//! `android/dev/dexdrop/DirectLinkBridge.java`.
//!
//! A joined network has no internet and is not the process's default, so
//! the engine's sockets to the host are bound to it with the NDK's
//! `android_setsocknetwork` and the network's handle.

//!
//! The bridge's answers are read everywhere (and tested on every CI host);
//! the calls exist only on Android.

use std::net::{IpAddr, Ipv6Addr};

use super::{Band, Hosted};
#[cfg(target_os = "android")]
pub use device::AndroidLink;

/// The end of the name of a Wi-Fi Direct group an Android phone hosts:
/// another Android phone joins it as a Wi-Fi Direct client, with its name
/// and passphrase, which needs no system dialog (a joiner that sees no
/// such end joins it as any network, with `WifiNetworkSpecifier`).
pub(crate) const ANDROID_GROUP: &str = "-Android";

/// The band a hint names, as the bridge takes it.
fn band_arg(band: Band) -> &'static str {
    match band {
        Band::Ghz5 => "5",
        Band::Ghz2_4 => "2.4",
        _ => "",
    }
}

/// What the bridge answered: `ok` and fields, or `error` and why.
fn answer(reply: Result<String, String>) -> Result<Vec<String>, String> {
    let reply = reply?;
    let mut lines = reply.split('\n').map(str::to_owned);
    match lines.next().as_deref() {
        Some("ok") => Ok(lines.collect()),
        Some("error") => Err(match lines.next().as_deref() {
            Some("permission") => "DexDrop may not use nearby Wi-Fi devices. Allow it in \
                                   Settings › Apps › DexDrop › Permissions."
                .to_owned(),
            Some(why) => why.to_owned(),
            None => "Android refused.".to_owned(),
        }),
        _ => Err(format!("Unexpected answer from Android: {reply}")),
    }
}

/// The bridge's `ok` fields for a hosted group: name, passphrase, band,
/// this device's address (a Wi-Fi Direct group is a /24; Wi-Fi Aware's
/// data paths are link-local, fe80::/10).
fn hosted(fields: &[String]) -> Result<Hosted, String> {
    let [ssid, passphrase, band, ip] = fields else {
        return Err("Android described the direct link oddly.".into());
    };
    Ok(Hosted {
        ssid: ssid.clone(),
        passphrase: passphrase.clone(),
        band: match band.as_str() {
            "5" => Band::Ghz5,
            "2.4" => Band::Ghz2_4,
            "aware" => Band::Aware,
            _ => Band::Auto,
        },
        ip: ip
            .parse::<IpAddr>()
            .map_err(|_| format!("Android gave an odd address: {ip}"))?,
        prefix: if band == "aware" { 10 } else { 24 },
    })
}

/// The bridge's `ok` fields for a Wi-Fi Aware data path: the network's
/// handle, the host's link-local address and the interface's index.
fn aware_path(fields: &[String]) -> Result<(u64, Ipv6Addr, u32), String> {
    let [handle, ip, scope] = fields else {
        return Err("Android described the Wi-Fi Aware data path oddly.".into());
    };
    Ok((
        handle.parse().map_err(|_| "Android named no network.")?,
        ip.parse()
            .map_err(|_| format!("Android gave an odd address: {ip}"))?,
        scope.parse().map_err(|_| "Android named no interface.")?,
    ))
}

#[cfg(target_os = "android")]
mod device {
    use std::{os::fd::AsRawFd, sync::OnceLock};

    use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6};

    use super::{ANDROID_GROUP, answer, aware_path, band_arg, hosted};
    use crate::direct::{
        Band, DirectHint, DirectLink, Hosted, Joined, new_aware_credentials, new_credentials,
    };
    use crate::jvm::Bridge;

    static BRIDGE: Bridge = Bridge::new("dev.dexdrop.DirectLinkBridge");

    /// Android's Wi-Fi Direct and Wi-Fi network requests.
    #[derive(Debug, Default)]
    pub struct AndroidLink {
        /// `(can_host, can_join)`, asked once.
        capabilities: OnceLock<(bool, bool)>,
    }

    impl AndroidLink {
        fn capabilities(&self) -> (bool, bool) {
            *self
                .capabilities
                .get_or_init(|| match BRIDGE.call("capabilities", &[]) {
                    Ok(text) => {
                        let mut parts = text.split(',');
                        (parts.next() == Some("host"), parts.next() == Some("join"))
                    }
                    Err(err) => {
                        tracing::warn!("direct link: {err}");
                        (false, false)
                    }
                })
        }
    }

    impl DirectLink for AndroidLink {
        fn can_host(&self) -> bool {
            self.capabilities().0
        }

        fn can_join(&self) -> bool {
            self.capabilities().1
        }

        fn host(&self) -> Result<Hosted, String> {
            let (ssid, passphrase) = new_credentials();
            let ssid = format!("{ssid}{ANDROID_GROUP}");
            // 5 GHz first: faster, and a phone's 2.4 GHz is often crowded; a
            // device or country that does not allow it gets 2.4 GHz.
            let mut why = String::new();
            for band in ["5", "2.4"] {
                match answer(BRIDGE.call("host", &[&ssid, &passphrase, band])) {
                    Ok(fields) => return hosted(&fields),
                    Err(err) if err.starts_with("DexDrop may not") => return Err(err),
                    // Wi-Fi Direct itself is taken, on any band: the bridge
                    // has already waited for it and tried again.
                    Err(err) if err.contains("in use by something else") => return Err(err),
                    Err(err) => why = err,
                }
            }
            Err(why)
        }

        fn stop(&self) {
            if let Err(err) = answer(BRIDGE.call("stop", &[])) {
                tracing::warn!("direct link: stopping: {err}");
            }
            let _ = BRIDGE.call("stopAware", &[]);
        }

        fn join(&self, hint: &DirectHint) -> Result<Box<dyn Joined>, String> {
            if hint.band == Band::Aware {
                let fields = answer(BRIDGE.call("joinAware", &[&hint.ssid, &hint.passphrase]))?;
                let (handle, ip, scope) = aware_path(&fields)?;
                return Ok(Box::new(AndroidJoined {
                    handle,
                    peer: Some((ip, scope)),
                }));
            }
            // Another Android phone's group: joined as a Wi-Fi Direct client,
            // with no system dialog; as any network when that fails.
            if hint.ssid.ends_with(ANDROID_GROUP) {
                let band = band_arg(hint.band);
                match answer(BRIDGE.call("joinGroup", &[&hint.ssid, &hint.passphrase, band])) {
                    Ok(_) => {
                        return Ok(Box::new(AndroidJoined {
                            handle: 0,
                            peer: None,
                        }));
                    }
                    Err(err) if err.starts_with("Turn on Wi-Fi") => return Err(err),
                    Err(err) => tracing::info!("direct link: as a Wi-Fi Direct client: {err}"),
                }
            }
            let fields = answer(BRIDGE.call("join", &[&hint.ssid, &hint.passphrase]))?;
            let handle = fields
                .first()
                .and_then(|h| h.parse::<u64>().ok())
                .ok_or("Android named no network.")?;
            Ok(Box::new(AndroidJoined { handle, peer: None }))
        }

        fn can_aware(&self) -> bool {
            // Asked each time: Aware comes and goes (Wi-Fi off, a hotspot).
            BRIDGE.call("awareAvailable", &[]).is_ok_and(|a| a == "yes")
        }

        fn host_aware(&self) -> Result<Hosted, String> {
            let (service, passphrase) = new_aware_credentials();
            hosted(&answer(BRIDGE.call("hostAware", &[&service, &passphrase]))?)
        }
    }

    /// A network joined for one transfer; dropping it leaves the network.
    struct AndroidJoined {
        /// `Network.getNetworkHandle()`; 0 for a Wi-Fi Direct group joined
        /// as a client, whose interface the system routes to as it is.
        handle: u64,
        /// A Wi-Fi Aware host's link-local address and interface index.
        peer: Option<(Ipv6Addr, u32)>,
    }

    #[link(name = "android")]
    unsafe extern "C" {
        /// `<android/multinetwork.h>` (API 23+): binds a socket to a network.
        fn android_setsocknetwork(network: u64, fd: std::ffi::c_int) -> std::ffi::c_int;
    }

    impl Joined for AndroidJoined {
        fn prepare(&self, socket: &socket2::Socket) -> std::io::Result<()> {
            if self.handle == 0 {
                return Ok(());
            }
            // SAFETY: a valid socket and a handle Android gave for a network
            // this process requested.
            if unsafe { android_setsocknetwork(self.handle, socket.as_raw_fd()) } == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }

        fn host(&self, port: u16) -> Option<SocketAddr> {
            self.peer
                .map(|(ip, scope)| SocketAddr::V6(SocketAddrV6::new(ip, port, 0, scope)))
        }
    }

    impl Drop for AndroidJoined {
        fn drop(&mut self) {
            if self.handle == 0 {
                let _ = BRIDGE.call("leaveGroup", &[]);
            } else {
                let _ = BRIDGE.call("leave", &[&self.handle.to_string()]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_read() {
        let fields = answer(Ok("ok\nDIRECT-k7-DexDrop\nQX9MK7P2\n5\n192.168.49.1".into())).unwrap();
        let group = hosted(&fields).unwrap();
        assert_eq!(group.band, Band::Ghz5);
        assert!(group.contains("192.168.49.7".parse().unwrap()));
        assert!(
            answer(Ok("error\npermission".into()))
                .unwrap_err()
                .contains("Settings")
        );
        assert_eq!(
            answer(Ok("error\nTurn on Wi-Fi first.".into())).unwrap_err(),
            "Turn on Wi-Fi first."
        );
    }

    /// An Android phone's group name ends so another knows it can join it as
    /// a Wi-Fi Direct client, and stays a valid network name; bands go to
    /// the bridge as it takes them.
    #[test]
    fn android_groups_say_so() {
        let (ssid, _) = crate::direct::new_credentials();
        let named = format!("{ssid}{ANDROID_GROUP}");
        assert!(named.starts_with("DIRECT-") && named.ends_with("-Android"));
        assert!(named.len() <= 32, "{named}");
        assert_eq!(band_arg(Band::Ghz5), "5");
        assert_eq!(band_arg(Band::Ghz2_4), "2.4");
        assert_eq!(band_arg(Band::Auto), "");
    }

    /// Wi-Fi Aware: the published service is link-local, and a data path
    /// names its network, the host's address and the interface.
    #[test]
    fn aware_answers_read() {
        let fields = answer(Ok("ok\nDexDrop-K7\nQX9MK7P2RT4VQX9M\naware\nfe80::".into())).unwrap();
        let service = hosted(&fields).unwrap();
        assert_eq!(service.band, Band::Aware);
        assert!(service.contains("fe80::8c3a:12ff:fe00:1".parse().unwrap()));
        assert!(!service.contains("2001:db8::1".parse().unwrap()));
        let fields = answer(Ok("ok\n4294967309\nfe80::8c3a:12ff:fe00:1\n23".into())).unwrap();
        assert_eq!(
            aware_path(&fields).unwrap(),
            (4294967309, "fe80::8c3a:12ff:fe00:1".parse().unwrap(), 23)
        );
        assert!(aware_path(&fields[..2]).is_err());
    }
}
