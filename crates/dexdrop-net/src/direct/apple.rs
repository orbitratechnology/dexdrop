//! The direct link on Apple devices (docs/CONNECTIVITY.md 4.3): Macs and
//! iPhones join a network another device hosts (an Android Wi-Fi Direct
//! group, a Windows or Linux access point); they do not host one (Apple
//! offers apps no way to, and AWDL already links Apple devices directly).
//!
//! - **macOS** joins with the system's `networksetup` tool, by the network's
//!   name and passphrase. CoreWLAN would need the Location permission to
//!   see networks' names since macOS 14; `networksetup` does not. Leaving
//!   turns Wi-Fi off and on, and the Mac joins its usual network again.
//! - **iOS** joins with `NEHotspotConfiguration` (the Hotspot Configuration
//!   entitlement): iOS asks the user to join, and the configuration, made
//!   to join once, is removed when the transfer is over.
//!
//! Either way the link is up once this device has an address on the host's
//! network. What reads `networksetup`'s answers is written everywhere and
//! tested on every CI host; the calls exist only on their platform.

#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::net::{IpAddr, Ipv4Addr};

#[cfg(any(target_os = "macos", target_os = "ios"))]
use super::same_network;

#[cfg(target_os = "ios")]
pub use ios::IosLink;
#[cfg(target_os = "macos")]
pub use macos::MacLink;

/// The Wi-Fi device in `networksetup -listallhardwareports`' answer
/// (`Hardware Port: Wi-Fi` then `Device: en0`).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn wifi_device(ports: &str) -> Option<String> {
    let mut lines = ports.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let Some(port) = line.strip_prefix("Hardware Port:") else {
            continue;
        };
        let port = port.trim();
        if port.eq_ignore_ascii_case("Wi-Fi") || port.eq_ignore_ascii_case("AirPort") {
            return lines
                .next()
                .and_then(|l| l.strip_prefix("Device:"))
                .map(|d| d.trim().to_owned())
                .filter(|d| !d.is_empty());
        }
    }
    None
}

/// What went wrong, from `networksetup -setairportnetwork`'s answer: it
/// exits 0 and says so on its output.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn join_failure(answer: &str, ssid: &str) -> Option<String> {
    let answer = answer.trim();
    if answer.is_empty() {
        return None;
    }
    let lower = answer.to_ascii_lowercase();
    Some(if lower.contains("could not find network") {
        format!("The direct link ({ssid}) is out of range.")
    } else if lower.contains("failed to join") || lower.contains("error") {
        format!("The Mac could not join the direct link: {answer}")
    } else {
        return None;
    })
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn ipv4s() -> Vec<Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        })
        .collect()
}

/// Waits until this device has an address on `host`'s network.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn wait_for_address(host: IpAddr) -> Result<(), String> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if ipv4s().into_iter().any(|ip| same_network(ip, host)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("The direct link was joined, but its host gave no address.".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        process::Command,
        sync::{Arc, OnceLock},
    };

    use super::{join_failure, wait_for_address, wifi_device};
    use crate::direct::{DirectHint, DirectLink, Hosted, Joined};

    const NETWORKSETUP: &str = "/usr/sbin/networksetup";

    fn run(args: &[&str]) -> Result<String, String> {
        let out = Command::new(NETWORKSETUP)
            .args(args)
            .output()
            .map_err(|e| format!("networksetup: {e}"))?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        if out.status.success() {
            Ok(text)
        } else {
            Err(text.trim().to_owned())
        }
    }

    fn device() -> Option<String> {
        run(&["-listallhardwareports"])
            .ok()
            .and_then(|ports| wifi_device(&ports))
    }

    /// The Mac's direct link: it joins, it does not host. Its Wi-Fi device
    /// is looked up once, on a thread of its own, so the engine's start
    /// never waits for `networksetup` (`can_join` is asked often, and says
    /// no until the answer is in).
    #[derive(Debug)]
    pub struct MacLink {
        device: Arc<OnceLock<Option<String>>>,
    }

    impl MacLink {
        pub fn new() -> Self {
            let found = Arc::new(OnceLock::new());
            let filling = found.clone();
            let _ = std::thread::Builder::new()
                .name("dexdrop-wifi-device".into())
                .spawn(move || {
                    let _ = filling.set(device());
                });
            MacLink { device: found }
        }

        /// The Wi-Fi device, looked up now if the thread has not answered.
        fn wifi(&self) -> Option<String> {
            self.device.get_or_init(device).clone()
        }
    }

    impl Default for MacLink {
        fn default() -> Self {
            Self::new()
        }
    }

    impl DirectLink for MacLink {
        fn can_host(&self) -> bool {
            false
        }

        fn can_join(&self) -> bool {
            self.device.get().is_some_and(Option::is_some)
        }

        fn host(&self) -> Result<Hosted, String> {
            Err("A Mac joins direct links; another device hosts them.".into())
        }

        fn stop(&self) {}

        fn join(&self, hint: &DirectHint) -> Result<Box<dyn Joined>, String> {
            let device = self.wifi().ok_or("This Mac has no Wi-Fi.")?;
            let answer = run(&["-setairportnetwork", &device, &hint.ssid, &hint.passphrase])?;
            if let Some(why) = join_failure(&answer, &hint.ssid) {
                return Err(why);
            }
            let joined = MacJoined {
                device,
                ssid: hint.ssid.clone(),
            };
            wait_for_address(hint.host.ip())?;
            Ok(Box::new(joined))
        }
    }

    struct MacJoined {
        device: String,
        ssid: String,
    }

    impl Joined for MacJoined {}

    impl Drop for MacJoined {
        /// Forgets the network and turns Wi-Fi off and on: the Mac joins
        /// its usual network again.
        fn drop(&mut self) {
            let _ = run(&["-removepreferredwirelessnetwork", &self.device, &self.ssid]);
            let _ = run(&["-setairportpower", &self.device, "off"]);
            let _ = run(&["-setairportpower", &self.device, "on"]);
        }
    }
}

#[cfg(target_os = "ios")]
mod ios {
    use std::{sync::mpsc, time::Duration};

    use block2::RcBlock;
    use objc2::AnyThread;
    use objc2_foundation::{NSError, NSString};
    use objc2_network_extension::{
        NEHotspotConfiguration, NEHotspotConfigurationError, NEHotspotConfigurationManager,
    };

    use super::wait_for_address;
    use crate::direct::{DirectHint, DirectLink, Hosted, Joined};

    /// The user declined, or this device is on that network already.
    const USER_DENIED: isize = NEHotspotConfigurationError::UserDenied.0;
    const ALREADY_ASSOCIATED: isize = NEHotspotConfigurationError::AlreadyAssociated.0;

    /// The iPhone's (and iPad's) direct link: it joins, it does not host.
    #[derive(Debug, Default)]
    pub struct IosLink;

    impl DirectLink for IosLink {
        fn can_host(&self) -> bool {
            false
        }

        fn can_join(&self) -> bool {
            true
        }

        fn host(&self) -> Result<Hosted, String> {
            Err("An iPhone joins direct links; another device hosts them.".into())
        }

        fn stop(&self) {}

        fn join(&self, hint: &DirectHint) -> Result<Box<dyn Joined>, String> {
            let ssid = NSString::from_str(&hint.ssid);
            let passphrase = NSString::from_str(&hint.passphrase);
            // SAFETY: valid strings; a WPA2 network (not WEP).
            let config = unsafe {
                NEHotspotConfiguration::initWithSSID_passphrase_isWEP(
                    NEHotspotConfiguration::alloc(),
                    &ssid,
                    &passphrase,
                    false,
                )
            };
            // Left when the app goes to the background, and forgotten.
            unsafe { config.setJoinOnce(true) };
            let (tx, rx) = mpsc::channel::<Result<(), String>>();
            let done = RcBlock::new(move |error: *mut NSError| {
                // SAFETY: iOS hands a valid error or none.
                let answer = match unsafe { error.as_ref() } {
                    None => Ok(()),
                    Some(e) if e.code() == ALREADY_ASSOCIATED => Ok(()),
                    Some(e) if e.code() == USER_DENIED => {
                        Err("You chose not to join the direct link.".to_owned())
                    }
                    Some(e) => Err(format!(
                        "The iPhone could not join the direct link: {}",
                        e.localizedDescription()
                    )),
                };
                let _ = tx.send(answer);
            });
            // SAFETY: a valid configuration and handler, which iOS keeps
            // until it calls it.
            unsafe {
                NEHotspotConfigurationManager::sharedManager()
                    .applyConfiguration_completionHandler(&config, Some(&done));
            }
            // The user answers iOS's prompt first.
            rx.recv_timeout(Duration::from_secs(120))
                .map_err(|_| "The direct link was not joined in time.".to_owned())??;
            let joined = IosJoined {
                ssid: hint.ssid.clone(),
            };
            wait_for_address(hint.host.ip())?;
            Ok(Box::new(joined))
        }
    }

    struct IosJoined {
        ssid: String,
    }

    impl Joined for IosJoined {}

    impl Drop for IosJoined {
        /// Leaves the network: its configuration goes.
        fn drop(&mut self) {
            let ssid = NSString::from_str(&self.ssid);
            // SAFETY: a valid string.
            unsafe {
                NEHotspotConfigurationManager::sharedManager().removeConfigurationForSSID(&ssid)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Wi-Fi port among a Mac's hardware ports, as older macOS named
    /// it too; none on a Mac without Wi-Fi (CI's runners).
    #[test]
    fn the_wifi_device_is_found() {
        let ports = "\nHardware Port: Ethernet\nDevice: en0\nEthernet Address: aa\n\n\
                     Hardware Port: Wi-Fi\nDevice: en1\nEthernet Address: bb\n";
        assert_eq!(wifi_device(ports).as_deref(), Some("en1"));
        let old = "Hardware Port: AirPort\nDevice: en2\n";
        assert_eq!(wifi_device(old).as_deref(), Some("en2"));
        assert_eq!(wifi_device("Hardware Port: Ethernet\nDevice: en0\n"), None);
        assert_eq!(wifi_device(""), None);
    }

    /// `networksetup` exits 0 whether it joined or not: its words say.
    #[test]
    fn a_failed_join_says_why() {
        assert_eq!(join_failure("", "DIRECT-k7-DexDrop"), None);
        assert_eq!(
            join_failure(
                "Could not find network DIRECT-k7-DexDrop.",
                "DIRECT-k7-DexDrop"
            )
            .as_deref(),
            Some("The direct link (DIRECT-k7-DexDrop) is out of range.")
        );
        assert!(
            join_failure(
                "Failed to join network DIRECT-k7-DexDrop.\nError: -3900",
                "DIRECT-k7-DexDrop"
            )
            .unwrap()
            .starts_with("The Mac could not join")
        );
    }
}
