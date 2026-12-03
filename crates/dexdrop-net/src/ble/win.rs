//! Bluetooth on Windows (ADR-018), through WinRT: a GATT service provider
//! serves the card and the handover and advertises DexDrop's service; an
//! advertisement watcher finds the others by that service; a GATT client
//! (`BluetoothLEDevice`) reads their cards and makes handover exchanges.
//!
//! A PC without Bluetooth LE, or with it off, says so and finds devices
//! over the network as before. A PC whose adapter cannot take the
//! peripheral role still finds the others and hands over to them.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use windows::{
    Devices::{
        Bluetooth::{
            Advertisement::{
                BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
                BluetoothLEScanningMode,
            },
            BluetoothAdapter, BluetoothCacheMode, BluetoothError, BluetoothLEDevice,
            GenericAttributeProfile::{
                GattCharacteristicProperties, GattCommunicationStatus,
                GattLocalCharacteristicParameters, GattProtectionLevel, GattProtocolError,
                GattReadRequestedEventArgs, GattServiceProvider,
                GattServiceProviderAdvertisingParameters, GattWriteOption,
                GattWriteRequestedEventArgs,
            },
        },
        Radios::RadioState,
    },
    Foundation::TypedEventHandler,
    Storage::Streams::{DataReader, DataWriter, IBuffer},
    core::{GUID, Ref},
};

use super::{
    CARD_UUID, Card, HANDOVER_TIMEOUT, HANDOVER_UUID, Radio, RadioEvent, SERVICE_UUID, Sample,
    now_ms,
};

/// A device not heard from for this long is gone.
const LOST: Duration = Duration::from_secs(30);
/// A card that could not be read is tried again after this long.
const RETRY: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    card: Vec<u8>,
    events: VecDeque<RadioEvent>,
    // The scanner, by Bluetooth address (12 hex digits).
    last_seen: HashMap<String, Instant>,
    card_of: HashMap<String, Card>,
    failed_at: HashMap<String, Instant>,
    reading: HashSet<String>,
    // The server, by the asking device's id.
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

fn guid(uuid: &str) -> GUID {
    GUID::from_u128(u128::from_str_radix(&uuid.replace('-', ""), 16).expect("a valid UUID"))
}

fn buffer(bytes: &[u8]) -> windows::core::Result<IBuffer> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    writer.DetachBuffer()
}

fn bytes(buffer: &IBuffer) -> windows::core::Result<Vec<u8>> {
    let mut out = vec![0; buffer.Length()? as usize];
    DataReader::FromBuffer(buffer)?.ReadBytes(&mut out)?;
    Ok(out)
}

fn explain(err: windows::core::Error) -> String {
    let message = err.message();
    if message.is_empty() {
        format!("{:#010x}", err.code().0)
    } else {
        message
    }
}

/// Windows' Bluetooth LE.
pub struct WindowsRadio {
    shared: Arc<Shared>,
    running: Mutex<Option<Running>>,
}

struct Running {
    provider: Option<GattServiceProvider>,
    watcher: BluetoothLEAdvertisementWatcher,
    cards: mpsc::Sender<String>,
}

impl std::fmt::Debug for WindowsRadio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowsRadio")
    }
}

impl Default for WindowsRadio {
    fn default() -> Self {
        WindowsRadio {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
            }),
            running: Mutex::new(None),
        }
    }
}

impl WindowsRadio {
    /// The GATT service: the card (read) and the handover (write, then
    /// read the answer), advertised by its service UUID.
    fn serve(shared: &Arc<Shared>) -> windows::core::Result<GattServiceProvider> {
        let made = GattServiceProvider::CreateAsync(guid(SERVICE_UUID))?.join()?;
        if made.Error()? != BluetoothError::Success {
            return Err(windows::core::Error::new(
                windows::core::HRESULT(-2147467259),
                format!("the service could not be made ({:?})", made.Error()?),
            ));
        }
        let provider = made.ServiceProvider()?;
        let service = provider.Service()?;
        for handover in [false, true] {
            let params = GattLocalCharacteristicParameters::new()?;
            params.SetCharacteristicProperties(if handover {
                GattCharacteristicProperties::Read | GattCharacteristicProperties::Write
            } else {
                GattCharacteristicProperties::Read
            })?;
            params.SetReadProtectionLevel(GattProtectionLevel::Plain)?;
            params.SetWriteProtectionLevel(GattProtectionLevel::Plain)?;
            let uuid = guid(if handover { HANDOVER_UUID } else { CARD_UUID });
            let characteristic = service
                .CreateCharacteristicAsync(uuid, &params)?
                .join()?
                .Characteristic()?;
            let reads = shared.clone();
            characteristic.ReadRequested(&TypedEventHandler::new(
                move |_, args: Ref<GattReadRequestedEventArgs>| {
                    let args = args.ok()?;
                    let deferral = args.GetDeferral()?;
                    let device = args.Session()?.DeviceId()?.Id()?.to_string();
                    let request = args.GetRequestAsync()?.join()?;
                    let offset = request.Offset()? as usize;
                    let value = {
                        let state = lock(&reads.state);
                        if handover {
                            state.answers.get(&device).cloned().unwrap_or_default()
                        } else {
                            state.card.clone()
                        }
                    };
                    if offset > value.len() {
                        request.RespondWithProtocolError(GattProtocolError::InvalidOffset()?)?;
                    } else {
                        request.RespondWithValue(&buffer(&value[offset..])?)?;
                    }
                    deferral.Complete()
                },
            ))?;
            if handover {
                let writes = shared.clone();
                characteristic.WriteRequested(&TypedEventHandler::new(
                    move |_, args: Ref<GattWriteRequestedEventArgs>| {
                        let args = args.ok()?;
                        let deferral = args.GetDeferral()?;
                        let device = args.Session()?.DeviceId()?.Id()?.to_string();
                        let request = args.GetRequestAsync()?.join()?;
                        let value = bytes(&request.Value()?)?;
                        written(&writes, device, request.Offset()? as usize, &value);
                        if request.Option()? == GattWriteOption::WriteWithResponse {
                            request.Respond()?;
                        }
                        deferral.Complete()
                    },
                ))?;
            }
        }
        let advertising = GattServiceProviderAdvertisingParameters::new()?;
        advertising.SetIsConnectable(true)?;
        advertising.SetIsDiscoverable(true)?;
        provider.StartAdvertisingWithParameters(&advertising)?;
        Ok(provider)
    }

    /// The watcher: devices advertising DexDrop's service.
    fn scan(
        shared: &Arc<Shared>,
        cards: &mpsc::Sender<String>,
    ) -> windows::core::Result<BluetoothLEAdvertisementWatcher> {
        let watcher = BluetoothLEAdvertisementWatcher::new()?;
        watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;
        watcher
            .AdvertisementFilter()?
            .Advertisement()?
            .ServiceUuids()?
            .Append(guid(SERVICE_UUID))?;
        let shared = shared.clone();
        let cards = cards.clone();
        watcher.Received(&TypedEventHandler::new(
            move |_, args: Ref<BluetoothLEAdvertisementReceivedEventArgs>| {
                let args = args.ok()?;
                let address = args.BluetoothAddress()?;
                // How strongly, for proximity (ADR-019).
                let rssi = args.RawSignalStrengthInDBm().ok();
                heard(&shared, &cards, format!("{address:012x}"), rssi);
                Ok(())
            },
        ))?;
        watcher.Start()?;
        Ok(watcher)
    }

    /// Connects to the device at `handle`, finds DexDrop's characteristic
    /// `uuid`, then reads it (`request: None`), or writes `request` and
    /// reads the answer again until it is there.
    fn ask(handle: &str, uuid: &str, request: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let address = u64::from_str_radix(handle, 16).map_err(|_| "not a Bluetooth address")?;
        let device = BluetoothLEDevice::FromBluetoothAddressAsync(address)
            .and_then(|op| op.join())
            .map_err(explain)?;
        let result = (|| -> Result<Vec<u8>, String> {
            let services = device
                .GetGattServicesForUuidWithCacheModeAsync(
                    guid(SERVICE_UUID),
                    BluetoothCacheMode::Uncached,
                )
                .and_then(|op| op.join())
                .map_err(explain)?;
            if services.Status().map_err(explain)? != GattCommunicationStatus::Success {
                return Err("it could not be reached".into());
            }
            let service = services
                .Services()
                .and_then(|all| all.GetAt(0))
                .map_err(|_| "no DexDrop service")?;
            let found = service
                .GetCharacteristicsForUuidWithCacheModeAsync(
                    guid(uuid),
                    BluetoothCacheMode::Uncached,
                )
                .and_then(|op| op.join())
                .map_err(explain);
            let characteristic = found.and_then(|found| {
                found
                    .Characteristics()
                    .and_then(|all| all.GetAt(0))
                    .map_err(|_| "no DexDrop characteristic".to_owned())
            });
            let outcome = characteristic.and_then(|characteristic| {
                let read = || -> Result<Vec<u8>, String> {
                    let result = characteristic
                        .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                        .and_then(|op| op.join())
                        .map_err(explain)?;
                    if result.Status().map_err(explain)? != GattCommunicationStatus::Success {
                        return Err("it did not let it be read".into());
                    }
                    result.Value().and_then(|v| bytes(&v)).map_err(explain)
                };
                let Some(request) = request else {
                    return read();
                };
                let written = characteristic
                    .WriteValueWithResultAndOptionAsync(
                        &buffer(request).map_err(explain)?,
                        GattWriteOption::WriteWithResponse,
                    )
                    .and_then(|op| op.join())
                    .map_err(explain)?;
                if written.Status().map_err(explain)? != GattCommunicationStatus::Success {
                    return Err("it did not take the request".into());
                }
                // Hosting a network for the transfer takes a few seconds:
                // the answer is read again until it is there.
                let deadline = Instant::now() + HANDOVER_TIMEOUT;
                while Instant::now() < deadline {
                    let answer = read()?;
                    if !answer.is_empty() {
                        return Ok(answer);
                    }
                    std::thread::sleep(Duration::from_millis(400));
                }
                Err("no answer in time".into())
            });
            let _ = service.Close();
            outcome
        })();
        let _ = device.Close();
        result
    }
}

/// Part of a request written by `device` from `offset`: once whole, it
/// goes to the engine.
fn written(shared: &Shared, device: String, offset: usize, value: &[u8]) {
    let mut state = lock(&shared.state);
    state.answers.remove(&device);
    let buffer = state.writes.entry(device.clone()).or_default();
    if offset == 0 {
        buffer.clear();
    }
    buffer.extend_from_slice(value);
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
}

/// A device advertising DexDrop's service was heard (how strongly, when
/// the adapter says): its card is read once.
fn heard(shared: &Shared, cards: &mpsc::Sender<String>, handle: String, rssi: Option<i16>) {
    let mut state = lock(&shared.state);
    state.last_seen.insert(handle.clone(), Instant::now());
    if let Some(dbm) = rssi.filter(|d| *d < 0)
        && state.card_of.contains_key(&handle)
    {
        state.events.push_back(RadioEvent::Heard {
            handle: handle.clone(),
            at_ms: now_ms(),
            sample: Sample::Rssi(dbm),
        });
    }
    let known = state.card_of.contains_key(&handle) || state.reading.contains(&handle);
    let recent = state
        .failed_at
        .get(&handle)
        .is_some_and(|at| at.elapsed() < RETRY);
    if !known && !recent {
        state.reading.insert(handle.clone());
        let _ = cards.send(handle);
    }
}

impl Radio for WindowsRadio {
    fn start(&self, card: &Card) -> Result<(), String> {
        lock(&self.shared.state).card = card.encode();
        let mut running = lock(&self.running);
        if running.is_some() {
            return Ok(());
        }
        let adapter = BluetoothAdapter::GetDefaultAsync()
            .and_then(|op| op.join())
            .map_err(|_| "This PC has no Bluetooth.")?;
        if !adapter.IsLowEnergySupported().unwrap_or(false) {
            return Err("This PC's Bluetooth has no Bluetooth LE.".into());
        }
        let on = adapter
            .GetRadioAsync()
            .and_then(|op| op.join())
            .and_then(|radio| radio.State())
            .is_ok_and(|state| state == RadioState::On);
        if !on {
            return Err("Bluetooth is off.".into());
        }
        // Some adapters cannot advertise a service: those PCs find the
        // others and hand over to them all the same.
        let provider = if adapter.IsPeripheralRoleSupported().unwrap_or(false) {
            match Self::serve(&self.shared) {
                Ok(provider) => Some(provider),
                Err(err) => {
                    tracing::info!("Bluetooth: cannot advertise: {}", explain(err));
                    None
                }
            }
        } else {
            None
        };
        let (cards, wanted) = mpsc::channel::<String>();
        let watcher = Self::scan(&self.shared, &cards)
            .map_err(|e| format!("Bluetooth could not scan: {}", explain(e)))?;
        // Cards are read one at a time.
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            while let Ok(handle) = wanted.recv() {
                let card = Self::ask(&handle, CARD_UUID, None).ok();
                let mut state = lock(&shared.state);
                state.reading.remove(&handle);
                match card.as_deref().and_then(Card::decode) {
                    Some(card) => {
                        if state.card_of.get(&handle) != Some(&card) {
                            state.card_of.insert(handle.clone(), card.clone());
                            state.events.push_back(RadioEvent::Seen { handle, card });
                        }
                    }
                    None => {
                        state.failed_at.insert(handle, Instant::now());
                    }
                }
            }
        });
        *running = Some(Running {
            provider,
            watcher,
            cards,
        });
        Ok(())
    }

    fn stop(&self) {
        if let Some(running) = lock(&self.running).take() {
            if let Some(provider) = &running.provider {
                let _ = provider.StopAdvertising();
            }
            let _ = running.watcher.Stop();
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
        if lock(&self.running).is_none() {
            return Err("Bluetooth is not running.".into());
        }
        Self::ask(handle, HANDOVER_UUID, Some(request))
            .map_err(|why| format!("The device did not answer over Bluetooth ({why})."))
    }
}
