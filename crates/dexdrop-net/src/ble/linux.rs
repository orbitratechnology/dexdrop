//! Bluetooth on Linux (ADR-018), through BlueZ on the system bus: DexDrop
//! exports its GATT service (the card and the handover) and an
//! advertisement, and registers them with the adapter's `GattManager1` and
//! `LEAdvertisingManager1`; it scans with a discovery filter on its
//! service, and reads cards and makes handover exchanges as a GATT client
//! (`Device1.Connect`, then the characteristic's `ReadValue` and
//! `WriteValue`).
//!
//! A computer with no Bluetooth adapter, or one that is off, says so and
//! finds devices over the network as before.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use zbus::{
    blocking::{Connection, Proxy},
    interface,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

use super::{
    CARD_UUID, Card, HANDOVER_TIMEOUT, HANDOVER_UUID, Radio, RadioEvent, SERVICE_UUID, Sample,
    now_ms,
};

const BLUEZ: &str = "org.bluez";
const APP: &str = "/dev/dexdrop/ble";
const SERVICE: &str = "/dev/dexdrop/ble/service0";
const CARD_PATH: &str = "/dev/dexdrop/ble/service0/card";
const HANDOVER_PATH: &str = "/dev/dexdrop/ble/service0/handover";
const ADVERT: &str = "/dev/dexdrop/ble/advertisement";
/// A device not heard from for this long is gone.
const LOST: Duration = Duration::from_secs(30);
/// A card that could not be read is tried again after this long.
const RETRY: Duration = Duration::from_secs(20);
/// How often discovery is checked: BlueZ ends it by itself when the
/// adapter is powered off and on, or suspended.
const CHECK: Duration = Duration::from_secs(10);
/// How long a connection may take to resolve the device's services.
const RESOLVE: Duration = Duration::from_secs(10);

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

#[derive(Default)]
struct State {
    card: Vec<u8>,
    events: VecDeque<RadioEvent>,
    // The scanner, by device object path.
    last_seen: HashMap<String, Instant>,
    card_of: HashMap<String, Card>,
    failed_at: HashMap<String, Instant>,
    reading: HashSet<String>,
    // The server, by the asking device's object path.
    answers: HashMap<String, Vec<u8>>,
    writes: HashMap<String, Vec<u8>>,
    asker: HashMap<u64, String>,
    next_id: u64,
}

struct Shared {
    state: Mutex<State>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn explain(err: zbus::Error) -> String {
    match err {
        zbus::Error::MethodError(name, Some(message), _) => format!("{name}: {message}"),
        other => other.to_string(),
    }
}

/// The offset and the asking device of a GATT request's options.
fn request_options(options: &HashMap<String, OwnedValue>) -> (usize, String) {
    let offset = options
        .get("offset")
        .and_then(|v| u16::try_from(v).ok())
        .map_or(0, usize::from);
    let device = options
        .get("device")
        .and_then(|v| match &**v {
            Value::ObjectPath(p) => Some(p.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    (offset, device)
}

// ---------------------------------------------------------------- the objects

struct Advertisement;

#[interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        "peripheral".into()
    }

    /// The service only: no name (the card says it).
    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<String> {
        vec![SERVICE_UUID.into()]
    }

    fn release(&self) {}
}

struct GattService;

#[interface(name = "org.bluez.GattService1")]
impl GattService {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        SERVICE_UUID.into()
    }

    #[zbus(property, name = "Primary")]
    fn primary(&self) -> bool {
        true
    }
}

struct Characteristic {
    handover: bool,
    shared: Arc<Shared>,
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl Characteristic {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        if self.handover {
            HANDOVER_UUID
        } else {
            CARD_UUID
        }
        .into()
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(SERVICE).expect("a valid path")
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        if self.handover {
            vec!["read".into(), "write".into()]
        } else {
            vec!["read".into()]
        }
    }

    fn read_value(&self, options: HashMap<String, OwnedValue>) -> zbus::fdo::Result<Vec<u8>> {
        let (offset, device) = request_options(&options);
        let state = lock(&self.shared.state);
        let value = if self.handover {
            state.answers.get(&device).cloned().unwrap_or_default()
        } else {
            state.card.clone()
        };
        if offset > value.len() {
            return Err(zbus::fdo::Error::Failed(
                "org.bluez.Error.InvalidOffset".into(),
            ));
        }
        Ok(value[offset..].to_vec())
    }

    fn write_value(
        &self,
        value: Vec<u8>,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<()> {
        if !self.handover {
            return Err(zbus::fdo::Error::NotSupported(
                "org.bluez.Error.NotPermitted".into(),
            ));
        }
        let (offset, device) = request_options(&options);
        let mut state = lock(&self.shared.state);
        state.answers.remove(&device);
        let buffer = state.writes.entry(device.clone()).or_default();
        if offset == 0 {
            buffer.clear();
        }
        buffer.extend_from_slice(&value);
        // A message is whole once it reads as one (a request has a fixed
        // size; an offer says its length).
        if super::is_whole(buffer) {
            let request = state.writes.remove(&device).unwrap_or_default();
            state.next_id += 1;
            let id = state.next_id;
            state.asker.insert(id, device.clone());
            state.events.push_back(RadioEvent::Request {
                id,
                from: device,
                request,
            });
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the radio

/// Linux's Bluetooth, through BlueZ.
pub struct BlueZRadio {
    shared: Arc<Shared>,
    running: Mutex<Option<Running>>,
}

struct Running {
    conn: Connection,
    adapter: OwnedObjectPath,
    cards: mpsc::Sender<String>,
    checked: Instant,
}

impl std::fmt::Debug for BlueZRadio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlueZRadio")
    }
}

impl Default for BlueZRadio {
    fn default() -> Self {
        BlueZRadio {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
            }),
            running: Mutex::new(None),
        }
    }
}

fn objects(conn: &Connection) -> zbus::Result<Objects> {
    Proxy::new(conn, BLUEZ, "/", "org.freedesktop.DBus.ObjectManager")?
        .call("GetManagedObjects", &())
}

/// The first Bluetooth adapter, and whether it is powered.
fn adapter(conn: &Connection) -> zbus::Result<Option<(OwnedObjectPath, bool)>> {
    for (path, interfaces) in objects(conn)? {
        if let Some(props) = interfaces.get("org.bluez.Adapter1") {
            let powered = props
                .get("Powered")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            return Ok(Some((path, powered)));
        }
    }
    Ok(None)
}

/// Whether the device's advertised services include DexDrop's.
fn offers_dexdrop(props: &HashMap<String, OwnedValue>) -> bool {
    props
        .get("UUIDs")
        .and_then(|v| <Vec<String>>::try_from(v.try_clone().ok()?).ok())
        .is_some_and(|uuids| uuids.iter().any(|u| u.eq_ignore_ascii_case(SERVICE_UUID)))
}

impl BlueZRadio {
    fn serve(
        conn: &Connection,
        adapter: &OwnedObjectPath,
        shared: &Arc<Shared>,
    ) -> zbus::Result<()> {
        let server = conn.object_server();
        server.at(APP, zbus::fdo::ObjectManager)?;
        server.at(SERVICE, GattService)?;
        server.at(
            CARD_PATH,
            Characteristic {
                handover: false,
                shared: shared.clone(),
            },
        )?;
        server.at(
            HANDOVER_PATH,
            Characteristic {
                handover: true,
                shared: shared.clone(),
            },
        )?;
        server.at(ADVERT, Advertisement)?;
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        Proxy::new(conn, BLUEZ, adapter.as_str(), "org.bluez.GattManager1")?.call::<_, _, ()>(
            "RegisterApplication",
            &(ObjectPath::try_from(APP)?, &options),
        )?;
        Proxy::new(
            conn,
            BLUEZ,
            adapter.as_str(),
            "org.bluez.LEAdvertisingManager1",
        )?
        .call::<_, _, ()>(
            "RegisterAdvertisement",
            &(ObjectPath::try_from(ADVERT)?, &options),
        )?;
        Ok(())
    }

    /// Starts discovery again when BlueZ has ended it (the adapter is on
    /// but no longer discovering).
    fn revive(&self) {
        let mut running = lock(&self.running);
        let Some(r) = running.as_mut() else {
            return;
        };
        if r.checked.elapsed() < CHECK {
            return;
        }
        r.checked = Instant::now();
        let Ok(proxy) = Proxy::new(&r.conn, BLUEZ, r.adapter.as_str(), "org.bluez.Adapter1") else {
            return;
        };
        let powered = proxy.get_property::<bool>("Powered").unwrap_or(false);
        let discovering = proxy.get_property::<bool>("Discovering").unwrap_or(true);
        if powered && !discovering {
            tracing::info!("Bluetooth: discovering again");
            if let Err(err) = Self::scan(&r.conn, &r.adapter) {
                tracing::info!("Bluetooth: could not discover again: {}", explain(err));
            }
        }
    }

    fn scan(conn: &Connection, adapter: &OwnedObjectPath) -> zbus::Result<()> {
        let proxy = Proxy::new(conn, BLUEZ, adapter.as_str(), "org.bluez.Adapter1")?;
        let filter: HashMap<&str, Value<'_>> = HashMap::from([
            ("UUIDs", Value::from(vec![SERVICE_UUID])),
            ("Transport", Value::from("le")),
            ("DuplicateData", Value::from(true)),
        ]);
        proxy.call::<_, _, ()>("SetDiscoveryFilter", &(filter,))?;
        proxy.call::<_, _, ()>("StartDiscovery", &())
    }

    /// Marks devices heard from, with their signal strength (BlueZ updates
    /// `RSSI` with each advertisement, `DuplicateData` being on), and
    /// queues the cards to read. Other changes (a connection made to read
    /// a card) are not advertisements and are left out.
    fn watch(conn: Connection, shared: Arc<Shared>, cards: mpsc::Sender<String>) {
        std::thread::spawn(move || {
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(BLUEZ)
                .and_then(|r| r.interface("org.freedesktop.DBus.Properties"))
                .and_then(|r| r.member("PropertiesChanged"))
                .map(|r| r.build());
            let Ok(rule) = rule else {
                return;
            };
            let Ok(messages) = zbus::blocking::MessageIterator::for_match_rule(rule, &conn, None)
            else {
                return;
            };
            for message in messages.flatten() {
                let Some(path) = message.header().path().map(|p| p.to_string()) else {
                    continue;
                };
                if !path.contains("/dev_") {
                    continue;
                }
                let body = message.body();
                let Ok((interface, changed, _)) =
                    body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                else {
                    continue;
                };
                if interface != "org.bluez.Device1" {
                    continue;
                }
                let rssi = changed.get("RSSI").and_then(|v| i16::try_from(v).ok());
                let advertised = rssi.is_some()
                    || ["UUIDs", "ServiceData", "ManufacturerData", "TxPower"]
                        .iter()
                        .any(|k| changed.contains_key(*k));
                if advertised {
                    Self::heard(&conn, &shared, &cards, &path, rssi);
                }
            }
        });
    }

    fn heard(
        conn: &Connection,
        shared: &Arc<Shared>,
        cards: &mpsc::Sender<String>,
        path: &str,
        rssi: Option<i16>,
    ) {
        let offers = Proxy::new(conn, BLUEZ, path, "org.bluez.Device1")
            .and_then(|p| p.get_property::<Vec<String>>("UUIDs"))
            .is_ok_and(|uuids| uuids.iter().any(|u| u.eq_ignore_ascii_case(SERVICE_UUID)));
        if !offers {
            return;
        }
        let mut state = lock(&shared.state);
        state.last_seen.insert(path.to_owned(), Instant::now());
        if let Some(rssi) = rssi
            && state.card_of.contains_key(path)
        {
            state.events.push_back(RadioEvent::Heard {
                handle: path.to_owned(),
                at_ms: now_ms(),
                sample: Sample::Rssi(rssi),
            });
        }
        let known = state.card_of.contains_key(path) || state.reading.contains(path);
        let recent = state
            .failed_at
            .get(path)
            .is_some_and(|at| at.elapsed() < RETRY);
        if !known && !recent {
            state.reading.insert(path.to_owned());
            let _ = cards.send(path.to_owned());
        }
    }

    /// Connects to the device at `path`, finds DexDrop's characteristic
    /// `uuid`, then reads it (`request: None`), or writes `request` and
    /// reads the answer again until it is there; disconnects.
    fn ask(
        conn: &Connection,
        path: &str,
        uuid: &str,
        request: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let device = Proxy::new(conn, BLUEZ, path, "org.bluez.Device1").map_err(explain)?;
        let result = (|| {
            device.call::<_, _, ()>("Connect", &()).map_err(explain)?;
            let deadline = Instant::now() + RESOLVE;
            while !device
                .get_property::<bool>("ServicesResolved")
                .unwrap_or(false)
            {
                if Instant::now() > deadline {
                    return Err("its services did not resolve".to_owned());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            let characteristic = objects(conn)
                .map_err(explain)?
                .into_iter()
                .find(|(p, interfaces)| {
                    p.as_str().starts_with(path)
                        && interfaces
                            .get("org.bluez.GattCharacteristic1")
                            .and_then(|c| c.get("UUID"))
                            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                            .is_some_and(|u| u.eq_ignore_ascii_case(uuid))
                })
                .map(|(p, _)| p)
                .ok_or("no DexDrop characteristic")?;
            let proxy = Proxy::new(
                conn,
                BLUEZ,
                characteristic.as_str(),
                "org.bluez.GattCharacteristic1",
            )
            .map_err(explain)?;
            let read = || -> Result<Vec<u8>, String> {
                let options: HashMap<&str, Value<'_>> = HashMap::new();
                proxy.call("ReadValue", &(options,)).map_err(explain)
            };
            let Some(request) = request else {
                return read();
            };
            let options: HashMap<&str, Value<'_>> =
                HashMap::from([("type", Value::from("request"))]);
            proxy
                .call::<_, _, ()>("WriteValue", &(request, options))
                .map_err(explain)?;
            // Hosting a network for the transfer takes a few seconds: the
            // answer is read again until it is there.
            let deadline = Instant::now() + HANDOVER_TIMEOUT;
            while Instant::now() < deadline {
                let answer = read()?;
                if !answer.is_empty() {
                    return Ok(answer);
                }
                std::thread::sleep(Duration::from_millis(400));
            }
            Err("no answer in time".to_owned())
        })();
        let _: zbus::Result<()> = device.call("Disconnect", &());
        result
    }
}

impl Radio for BlueZRadio {
    fn start(&self, card: &Card) -> Result<(), String> {
        lock(&self.shared.state).card = card.encode();
        let mut running = lock(&self.running);
        if running.is_some() {
            return Ok(());
        }
        let conn = Connection::system()
            .map_err(|e| format!("Bluetooth is not reachable: {}", explain(e)))?;
        let (adapter, powered) = adapter(&conn)
            .map_err(|e| format!("Bluetooth is not reachable: {}", explain(e)))?
            .ok_or("This computer has no Bluetooth.")?;
        if !powered {
            return Err("Bluetooth is off.".into());
        }
        Self::serve(&conn, &adapter, &self.shared)
            .map_err(|e| format!("Bluetooth could not advertise: {}", explain(e)))?;
        Self::scan(&conn, &adapter)
            .map_err(|e| format!("Bluetooth could not scan: {}", explain(e)))?;
        let (cards, wanted) = mpsc::channel::<String>();
        // Cards are read one at a time.
        {
            let conn = conn.clone();
            let shared = self.shared.clone();
            std::thread::spawn(move || {
                while let Ok(path) = wanted.recv() {
                    let card = Self::ask(&conn, &path, CARD_UUID, None).ok();
                    let mut state = lock(&shared.state);
                    state.reading.remove(&path);
                    match card.as_deref().and_then(Card::decode) {
                        Some(card) => {
                            if state.card_of.get(&path) != Some(&card) {
                                state.card_of.insert(path.clone(), card.clone());
                                state
                                    .events
                                    .push_back(RadioEvent::Seen { handle: path, card });
                            }
                        }
                        None => {
                            state.failed_at.insert(path, Instant::now());
                        }
                    }
                }
            });
        }
        // Devices found before: heard of once now.
        if let Ok(all) = objects(&conn) {
            for (path, interfaces) in all {
                if interfaces
                    .get("org.bluez.Device1")
                    .is_some_and(offers_dexdrop)
                {
                    Self::heard(&conn, &self.shared, &cards, path.as_str(), None);
                }
            }
        }
        Self::watch(conn.clone(), self.shared.clone(), cards.clone());
        *running = Some(Running {
            conn,
            adapter,
            cards,
            checked: Instant::now(),
        });
        Ok(())
    }

    fn stop(&self) {
        if let Some(running) = lock(&self.running).take() {
            let adapter = running.adapter.as_str();
            if let Ok(p) = Proxy::new(
                &running.conn,
                BLUEZ,
                adapter,
                "org.bluez.LEAdvertisingManager1",
            ) {
                let _: zbus::Result<()> = p.call(
                    "UnregisterAdvertisement",
                    &(ObjectPath::from_static_str_unchecked(ADVERT),),
                );
            }
            if let Ok(p) = Proxy::new(&running.conn, BLUEZ, adapter, "org.bluez.GattManager1") {
                let _: zbus::Result<()> = p.call(
                    "UnregisterApplication",
                    &(ObjectPath::from_static_str_unchecked(APP),),
                );
            }
            if let Ok(p) = Proxy::new(&running.conn, BLUEZ, adapter, "org.bluez.Adapter1") {
                let _: zbus::Result<()> = p.call("StopDiscovery", &());
            }
            drop(running.cards);
        }
        let mut state = lock(&self.shared.state);
        let gone: Vec<String> = state.card_of.drain().map(|(h, _)| h).collect();
        for handle in gone {
            state.events.push_back(RadioEvent::Lost { handle });
        }
        state.last_seen.clear();
        state.failed_at.clear();
    }

    fn poll(&self) -> Vec<RadioEvent> {
        self.revive();
        let mut state = lock(&self.shared.state);
        let stale: Vec<String> = state
            .last_seen
            .iter()
            .filter(|(_, at)| at.elapsed() > LOST)
            .map(|(h, _)| h.clone())
            .collect();
        for handle in stale {
            state.last_seen.remove(&handle);
            if state.card_of.remove(&handle).is_some() {
                state.events.push_back(RadioEvent::Lost { handle });
            }
        }
        state.events.drain(..).collect()
    }

    fn respond(&self, id: u64, answer: &[u8]) {
        let mut state = lock(&self.shared.state);
        if let Some(device) = state.asker.remove(&id) {
            state.answers.insert(device, answer.to_vec());
        }
    }

    fn exchange(&self, handle: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        let conn = lock(&self.running)
            .as_ref()
            .map(|r| r.conn.clone())
            .ok_or("Bluetooth is not running.")?;
        Self::ask(&conn, handle, HANDOVER_UUID, Some(request))
            .map_err(|why| format!("The device did not answer over Bluetooth ({why})."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_say_where_they_start_and_who_asks() {
        let device = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";
        let options: HashMap<String, OwnedValue> = HashMap::from([
            ("offset".to_owned(), OwnedValue::from(22u16)),
            (
                "device".to_owned(),
                Value::from(ObjectPath::try_from(device).unwrap())
                    .try_into()
                    .unwrap(),
            ),
        ]);
        assert_eq!(request_options(&options), (22, device.to_owned()));
        assert_eq!(request_options(&HashMap::new()), (0, String::new()));
    }

    #[test]
    fn requests_reach_the_engine_and_answers_go_to_the_asker() {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
        });
        let handover = Characteristic {
            handover: true,
            shared: shared.clone(),
        };
        let asker = |device: &str, offset: u16| -> HashMap<String, OwnedValue> {
            HashMap::from([
                ("offset".to_owned(), OwnedValue::from(offset)),
                (
                    "device".to_owned(),
                    Value::from(ObjectPath::try_from(device).unwrap())
                        .try_into()
                        .unwrap(),
                ),
            ])
        };
        let (_, key) = super::super::fresh_key().unwrap();
        let request = super::super::Request {
            from: dexdrop_core::identity::Identity::generate()
                .unwrap()
                .peer_id(),
            need_direct: true,
            aware: false,
            hosts: false,
            hosting: false,
            key,
        }
        .encode();
        let phone = "/org/bluez/hci0/dev_01";
        // Written in two parts, as a short MTU splits it.
        handover
            .write_value(request[..20].to_vec(), asker(phone, 0))
            .unwrap();
        assert!(lock(&shared.state).events.is_empty());
        handover
            .write_value(request[20..].to_vec(), asker(phone, 20))
            .unwrap();
        let id = match lock(&shared.state).events.pop_front() {
            Some(RadioEvent::Request {
                id,
                from,
                request: got,
            }) => {
                assert_eq!(from, phone);
                assert_eq!(got, request);
                id
            }
            other => panic!("{other:?}"),
        };
        // Nothing to read until the engine answers; then only the asker reads it.
        assert!(handover.read_value(asker(phone, 0)).unwrap().is_empty());
        let radio = BlueZRadio {
            shared,
            running: Mutex::new(None),
        };
        radio.respond(id, b"the answer");
        assert_eq!(handover.read_value(asker(phone, 0)).unwrap(), b"the answer");
        assert_eq!(handover.read_value(asker(phone, 4)).unwrap(), b"answer");
        assert!(
            handover
                .read_value(asker("/org/bluez/hci0/dev_02", 0))
                .unwrap()
                .is_empty()
        );
    }
}
