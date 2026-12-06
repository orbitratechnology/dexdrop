//! Whether the device has Bluetooth, Wi-Fi and (Android 11 and earlier)
//! location services, whether they are on, and the system's own way to
//! turn each on (docs/ARCHITECTURE.md ADR-021).
//!
//! The app asks before what it needs is used: a radio this device does not
//! have ([`Power::Missing`]) is never asked for, one the system answers for
//! itself ([`Power::Unknown`]: Apple's Bluetooth shows its own alert, an
//! iPhone's Wi-Fi has no API) is left to it. Calls block (a system service,
//! D-Bus, `networksetup`): make them off the UI thread.

use std::sync::{Arc, RwLock};

/// What can be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Radio {
    /// Bluetooth LE: finding devices with no network in common, and
    /// handing over (ADR-018).
    Bluetooth,
    /// Wi-Fi: the network in common, Wi-Fi Aware and Wi-Fi Direct.
    Wifi,
    /// Location services: Android 11 and earlier find nothing over
    /// Bluetooth or Wi-Fi Direct without them.
    Location,
}

impl Radio {
    /// In the order they are asked for.
    pub const ALL: [Radio; 3] = [Radio::Bluetooth, Radio::Location, Radio::Wifi];

    /// The name the user knows it by.
    pub fn name(self) -> &'static str {
        match self {
            Radio::Bluetooth => "Bluetooth",
            Radio::Wifi => "Wi-Fi",
            Radio::Location => "Location",
        }
    }
}

/// Whether a radio is there and on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// Not on this device (or not needed on it): never asked for.
    Missing,
    /// There, and off: worth asking for.
    Off,
    /// There, and on.
    On,
    /// Not known here: the system asks for itself, or cannot be asked.
    Unknown,
}

/// What asking to turn a radio on did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Switch {
    /// It is on.
    On,
    /// The system shows its own prompt (Android's dialog or panel): the
    /// answer comes when the app is back in front.
    Asked,
    /// It could not be turned on: why, in the user's words.
    Cannot(String),
}

/// A platform's radios, or a test's fake.
pub trait Backend: Send + Sync {
    /// Whether `radio` is there and on.
    fn power(&self, radio: Radio) -> Power;

    /// Whether [`Backend::switch_on`] shows the system's own prompt
    /// (Android), so the app asks nothing first; where it turns the radio
    /// on at once (computers), the app asks first, with an alert.
    fn system_prompt(&self, radio: Radio) -> bool;

    /// Turns `radio` on, or asks the system to.
    fn switch_on(&self, radio: Radio) -> Switch;
}

/// Radios nobody knows about: they are never asked for.
#[allow(dead_code)]
struct Unknown;

impl Backend for Unknown {
    fn power(&self, _: Radio) -> Power {
        Power::Unknown
    }

    fn system_prompt(&self, _: Radio) -> bool {
        false
    }

    fn switch_on(&self, _: Radio) -> Switch {
        Switch::Cannot("This device turns it on in its own settings.".into())
    }
}

static BACKEND: RwLock<Option<Arc<dyn Backend>>> = RwLock::new(None);

/// Replaces the platform's radios with `backend` (a test's fake) for the
/// whole process; `None` goes back to the platform's.
pub fn set_backend(backend: Option<Arc<dyn Backend>>) {
    *BACKEND.write().unwrap_or_else(|e| e.into_inner()) = backend;
}

/// The radios in use: the ones [`set_backend`] set, else the platform's.
pub fn backend() -> Arc<dyn Backend> {
    if let Some(backend) = BACKEND.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return backend.clone();
    }
    platform()
}

fn platform() -> Arc<dyn Backend> {
    #[cfg(target_os = "android")]
    let radios = Arc::new(android::AndroidRadios);
    #[cfg(windows)]
    let radios = Arc::new(win::WindowsRadios);
    #[cfg(target_os = "linux")]
    let radios = Arc::new(linux::LinuxRadios);
    #[cfg(target_os = "macos")]
    let radios = Arc::new(mac::MacRadios);
    #[cfg(not(any(
        target_os = "android",
        windows,
        target_os = "linux",
        target_os = "macos"
    )))]
    let radios = Arc::new(Unknown);
    radios
}

/// A state as `RadiosBridge.java` writes it.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn android_power(text: &str) -> Power {
    match text {
        "on" => Power::On,
        "off" => Power::Off,
        "missing" => Power::Missing,
        _ => Power::Unknown,
    }
}

/// An answer of `RadiosBridge.java`'s `ask…`.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn android_switch(radio: Radio, text: &str) -> Switch {
    match text {
        "on" => Switch::On,
        "asked" => Switch::Asked,
        "!permission" => Switch::Cannot(format!(
            "DexDrop may not turn {} on: allow Nearby devices in its settings.",
            radio.name()
        )),
        other => Switch::Cannot(format!(
            "{} could not be turned on ({}).",
            radio.name(),
            other.trim_start_matches('!')
        )),
    }
}

/// Whether `networksetup -getairportpower` says the Wi-Fi is on
/// ("Wi-Fi Power (en0): On").
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn airport_power(text: &str) -> Option<bool> {
    let state = text.trim().rsplit(':').next()?.trim();
    match state {
        "On" => Some(true),
        "Off" => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "android")]
mod android {
    use super::{Backend, Power, Radio, Switch, android_power, android_switch};
    use crate::jvm::Bridge;

    static BRIDGE: Bridge = Bridge::new("dev.dexdrop.RadiosBridge");

    fn method(radio: Radio, ask: bool) -> &'static str {
        match (radio, ask) {
            (Radio::Bluetooth, false) => "bluetooth",
            (Radio::Wifi, false) => "wifi",
            (Radio::Location, false) => "location",
            (Radio::Bluetooth, true) => "askBluetooth",
            (Radio::Wifi, true) => "askWifi",
            (Radio::Location, true) => "askLocation",
        }
    }

    /// Android's: `RadiosBridge.java`.
    pub(super) struct AndroidRadios;

    impl Backend for AndroidRadios {
        fn power(&self, radio: Radio) -> Power {
            match BRIDGE.call(method(radio, false), &[]) {
                Ok(text) => android_power(&text),
                Err(err) => {
                    tracing::warn!("radios: {err}");
                    Power::Unknown
                }
            }
        }

        fn system_prompt(&self, _: Radio) -> bool {
            true
        }

        fn switch_on(&self, radio: Radio) -> Switch {
            match BRIDGE.call(method(radio, true), &[]) {
                Ok(text) => android_switch(radio, &text),
                Err(err) => Switch::Cannot(err),
            }
        }
    }
}

#[cfg(windows)]
mod win {
    use windows::Devices::{
        Bluetooth::BluetoothAdapter,
        Radios::{Radio as WinRadio, RadioAccessStatus, RadioKind, RadioState},
    };

    use super::{Backend, Power, Radio, Switch};

    /// The PC's radio of `kind`, if it has one.
    fn find(kind: RadioKind) -> Option<WinRadio> {
        let radios = WinRadio::GetRadiosAsync().ok()?.join().ok()?;
        (0..radios.Size().ok()?)
            .filter_map(|i| radios.GetAt(i).ok())
            .find(|r| r.Kind().is_ok_and(|k| k == kind))
    }

    fn kind(radio: Radio) -> Option<RadioKind> {
        match radio {
            Radio::Bluetooth => Some(RadioKind::Bluetooth),
            Radio::Wifi => Some(RadioKind::WiFi),
            Radio::Location => None,
        }
    }

    /// Whether the PC's Bluetooth does Bluetooth LE (what DexDrop uses).
    fn low_energy() -> bool {
        BluetoothAdapter::GetDefaultAsync()
            .and_then(|op| op.join())
            .and_then(|adapter| adapter.IsLowEnergySupported())
            .unwrap_or(false)
    }

    /// Windows': `Windows.Devices.Radios`, which turns them on the way the
    /// quick settings do (the app asks first).
    pub(super) struct WindowsRadios;

    impl Backend for WindowsRadios {
        fn power(&self, radio: Radio) -> Power {
            let Some(kind) = kind(radio) else {
                return Power::Missing;
            };
            if radio == Radio::Bluetooth && !low_energy() {
                return Power::Missing;
            }
            match find(kind).map(|r| r.State()) {
                None => Power::Missing,
                Some(Ok(RadioState::On)) => Power::On,
                Some(Ok(RadioState::Off)) => Power::Off,
                // Disabled: switched off in hardware or by the
                // administrator, which no app can turn on.
                Some(_) => Power::Unknown,
            }
        }

        fn system_prompt(&self, _: Radio) -> bool {
            false
        }

        fn switch_on(&self, radio: Radio) -> Switch {
            let Some(found) = kind(radio).and_then(find) else {
                return Switch::Cannot(format!("This PC has no {}.", radio.name()));
            };
            let allowed = WinRadio::RequestAccessAsync()
                .and_then(|op| op.join())
                .is_ok_and(|s| s == RadioAccessStatus::Allowed);
            if !allowed {
                return Switch::Cannot(format!(
                    "Windows does not let apps turn {} on: turn it on in Quick Settings.",
                    radio.name()
                ));
            }
            match found.SetStateAsync(RadioState::On).and_then(|op| op.join()) {
                Ok(RadioAccessStatus::Allowed) => Switch::On,
                _ => Switch::Cannot(format!(
                    "{} could not be turned on: turn it on in Quick Settings.",
                    radio.name()
                )),
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use zbus::{
        blocking::{Connection, Proxy},
        zvariant::{OwnedObjectPath, OwnedValue, Value},
    };

    use super::{Backend, Power, Radio, Switch};

    const BLUEZ: &str = "org.bluez";
    const NM: &str = "org.freedesktop.NetworkManager";
    const NM_PATH: &str = "/org/freedesktop/NetworkManager";
    /// NetworkManager's `NM_DEVICE_TYPE_WIFI`.
    const WIFI_DEVICE: u32 = 2;

    type Objects = std::collections::HashMap<
        OwnedObjectPath,
        std::collections::HashMap<String, std::collections::HashMap<String, OwnedValue>>,
    >;

    /// BlueZ's first adapter, and whether it is powered.
    fn adapter(conn: &Connection) -> Option<(OwnedObjectPath, bool)> {
        let objects: Objects = Proxy::new(conn, BLUEZ, "/", "org.freedesktop.DBus.ObjectManager")
            .ok()?
            .call("GetManagedObjects", &())
            .ok()?;
        objects.into_iter().find_map(|(path, interfaces)| {
            let props = interfaces.get("org.bluez.Adapter1")?;
            let powered = props
                .get("Powered")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            Some((path, powered))
        })
    }

    fn manager(conn: &Connection) -> Option<Proxy<'_>> {
        Proxy::new(conn, NM, NM_PATH, NM).ok()
    }

    /// Whether NetworkManager knows a Wi-Fi device.
    fn has_wifi(conn: &Connection, nm: &Proxy<'_>) -> Option<bool> {
        let devices: Vec<OwnedObjectPath> = nm.call("GetAllDevices", &()).ok()?;
        Some(devices.iter().any(|path| {
            Proxy::new(
                conn,
                NM,
                path.as_str(),
                "org.freedesktop.NetworkManager.Device",
            )
            .and_then(|d| d.get_property::<u32>("DeviceType"))
            .is_ok_and(|t| t == WIFI_DEVICE)
        }))
    }

    fn set(conn: &Connection, dest: &str, path: &str, interface: &str, name: &str) -> bool {
        Proxy::new(conn, dest, path, "org.freedesktop.DBus.Properties")
            .and_then(|p| p.call::<_, _, ()>("Set", &(interface, name, Value::from(true))))
            .is_ok()
    }

    /// Linux's: BlueZ's adapter and NetworkManager's Wi-Fi switch, turned
    /// on over the system bus as the desktop's own switches do (the app
    /// asks first).
    pub(super) struct LinuxRadios;

    impl Backend for LinuxRadios {
        fn power(&self, radio: Radio) -> Power {
            let Ok(conn) = Connection::system() else {
                return Power::Unknown;
            };
            match radio {
                Radio::Bluetooth => match adapter(&conn) {
                    Some((_, true)) => Power::On,
                    Some((_, false)) => Power::Off,
                    None => Power::Missing,
                },
                Radio::Wifi => {
                    let Some(nm) = manager(&conn) else {
                        return Power::Unknown;
                    };
                    match has_wifi(&conn, &nm) {
                        Some(false) => return Power::Missing,
                        None => return Power::Unknown,
                        Some(true) => {}
                    }
                    // Off in hardware (a switch, airplane mode by key): no
                    // app can turn it on.
                    if nm
                        .get_property::<bool>("WirelessHardwareEnabled")
                        .is_ok_and(|on| !on)
                    {
                        return Power::Unknown;
                    }
                    match nm.get_property::<bool>("WirelessEnabled") {
                        Ok(true) => Power::On,
                        Ok(false) => Power::Off,
                        Err(_) => Power::Unknown,
                    }
                }
                Radio::Location => Power::Missing,
            }
        }

        fn system_prompt(&self, _: Radio) -> bool {
            false
        }

        fn switch_on(&self, radio: Radio) -> Switch {
            let Ok(conn) = Connection::system() else {
                return Switch::Cannot("The system bus is not reachable.".into());
            };
            let done = match radio {
                Radio::Bluetooth => adapter(&conn).is_some_and(|(path, _)| {
                    set(&conn, BLUEZ, path.as_str(), "org.bluez.Adapter1", "Powered")
                }),
                Radio::Wifi => set(&conn, NM, NM_PATH, NM, "WirelessEnabled"),
                Radio::Location => false,
            };
            if done {
                Switch::On
            } else {
                Switch::Cannot(format!(
                    "{} could not be turned on: turn it on in the system's settings.",
                    radio.name()
                ))
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::process::Command;

    use super::{Backend, Power, Radio, Switch, airport_power};

    const NETWORKSETUP: &str = "/usr/sbin/networksetup";

    fn run(args: &[&str]) -> Option<String> {
        let out = Command::new(NETWORKSETUP).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn device() -> Option<String> {
        run(&["-listallhardwareports"]).and_then(|ports| crate::direct::wifi_device(&ports))
    }

    /// The Mac's: Wi-Fi through `networksetup` (the app asks first);
    /// Bluetooth is CoreBluetooth's own alert (`ble/apple.rs`).
    pub(super) struct MacRadios;

    impl Backend for MacRadios {
        fn power(&self, radio: Radio) -> Power {
            match radio {
                Radio::Bluetooth => Power::Unknown,
                Radio::Location => Power::Missing,
                Radio::Wifi => {
                    let Some(device) = device() else {
                        return Power::Missing;
                    };
                    match run(&["-getairportpower", &device]).and_then(|t| airport_power(&t)) {
                        Some(true) => Power::On,
                        Some(false) => Power::Off,
                        None => Power::Unknown,
                    }
                }
            }
        }

        fn system_prompt(&self, _: Radio) -> bool {
            false
        }

        fn switch_on(&self, radio: Radio) -> Switch {
            let turned = (radio == Radio::Wifi)
                .then(device)
                .flatten()
                .and_then(|device| run(&["-setairportpower", &device, "on"]))
                .is_some();
            if turned {
                Switch::On
            } else {
                Switch::Cannot(format!(
                    "{} could not be turned on: turn it on in Control Center.",
                    radio.name()
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_states_and_answers_are_read() {
        assert_eq!(android_power("on"), Power::On);
        assert_eq!(android_power("off"), Power::Off);
        assert_eq!(android_power("missing"), Power::Missing);
        assert_eq!(android_power("blocked"), Power::Unknown);
        assert_eq!(android_switch(Radio::Wifi, "asked"), Switch::Asked);
        assert_eq!(android_switch(Radio::Wifi, "on"), Switch::On);
        assert!(matches!(
            android_switch(Radio::Bluetooth, "!permission"),
            Switch::Cannot(why) if why.contains("Nearby devices")
        ));
    }

    #[test]
    fn the_macs_wifi_power_is_read() {
        assert_eq!(airport_power("Wi-Fi Power (en0): On\n"), Some(true));
        assert_eq!(airport_power("Wi-Fi Power (en1): Off"), Some(false));
        assert_eq!(airport_power("en0 is not a Wi-Fi interface."), None);
    }

    #[test]
    fn a_fake_replaces_the_platforms() {
        struct AllOn;
        impl Backend for AllOn {
            fn power(&self, _: Radio) -> Power {
                Power::On
            }
            fn system_prompt(&self, _: Radio) -> bool {
                true
            }
            fn switch_on(&self, _: Radio) -> Switch {
                Switch::On
            }
        }
        set_backend(Some(Arc::new(AllOn)));
        assert_eq!(backend().power(Radio::Bluetooth), Power::On);
        set_backend(None);
    }
}
