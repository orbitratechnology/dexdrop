//! Bluetooth on iPhones and Macs (ADR-018): CoreBluetooth's peripheral
//! manager advertises DexDrop's service and serves the card and the
//! handover; its central manager scans, reads the cards of the devices it
//! finds and makes the handover exchanges.
//!
//! Both managers run on a serial dispatch queue of their own: CoreBluetooth
//! calls go through it (`on_queue`), and their delegate's callbacks arrive
//! on it, so the CoreBluetooth objects are touched there only. What the
//! callbacks learn goes to the radio's state (behind a mutex) and, for an
//! exchange in progress, to the thread that waits for it.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::{Duration, Instant},
};

use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::{
    AllocAnyThread, DefinedClass, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_bluetooth::{
    CBATTError, CBATTRequest, CBAdvertisementDataServiceUUIDsKey, CBAttributePermissions,
    CBCentralManager, CBCentralManagerDelegate, CBCentralManagerOptionShowPowerAlertKey,
    CBCentralManagerScanOptionAllowDuplicatesKey, CBCharacteristic, CBCharacteristicProperties,
    CBCharacteristicWriteType, CBManagerState, CBMutableCharacteristic, CBMutableService,
    CBPeripheral, CBPeripheralDelegate, CBPeripheralManager, CBPeripheralManagerDelegate,
    CBService, CBUUID,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSNumber, NSString};

use super::{
    CARD_UUID, Card, HANDOVER_TIMEOUT, HANDOVER_UUID, Radio, RadioEvent, SERVICE_UUID, Sample,
    now_ms,
};

/// A device not heard from for this long is gone.
const LOST: Duration = Duration::from_secs(30);
/// A card that could not be read is tried again after this long.
const RETRY: Duration = Duration::from_secs(20);
/// One step of a GATT exchange (connecting, discovering, reading).
const STEP: Duration = Duration::from_secs(10);

/// CoreBluetooth's objects, moved to the queue they belong to: only opened
/// there (`on_queue`).
struct OnQueue<T>(T);
// SAFETY: the value is only used on the radio's serial queue.
unsafe impl<T> Send for OnQueue<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for OnQueue<T> {}

/// What happened in one exchange with a device, for the thread waiting on
/// it.
enum Step {
    Connected,
    Services,
    Characteristics,
    Value(Vec<u8>),
    Written,
    Failed(String),
}

#[derive(Default)]
struct State {
    /// The card served, and whether the radio should run.
    card: Vec<u8>,
    on: bool,
    manager_state: Option<CBManagerState>,
    events: VecDeque<RadioEvent>,
    // The scanner, by peripheral identifier.
    last_seen: HashMap<String, Instant>,
    card_of: HashMap<String, Card>,
    failed_at: HashMap<String, Instant>,
    reading: HashSet<String>,
    // The server, by central identifier.
    answers: HashMap<String, Vec<u8>>,
    writes: HashMap<String, Vec<u8>>,
    asker: HashMap<u64, String>,
    next_id: u64,
    /// The thread waiting for an exchange with a peripheral.
    waiting: HashMap<String, mpsc::Sender<Step>>,
}

struct Shared {
    state: Mutex<State>,
    /// Signalled when the managers say what state they are in.
    changed: Condvar,
    /// Peripherals found (CoreBluetooth needs them kept to connect), by
    /// identifier; only used on the queue.
    peripherals: Mutex<HashMap<String, OnQueue<Retained<CBPeripheral>>>>,
    cards: mpsc::Sender<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn uuid(text: &str) -> Retained<CBUUID> {
    // SAFETY: a well-formed 128-bit UUID string.
    unsafe { CBUUID::UUIDWithString(&NSString::from_str(text)) }
}

fn same(a: &CBUUID, b: &str) -> bool {
    // SAFETY: reading a UUID's string.
    unsafe { a.UUIDString() }
        .to_string()
        .eq_ignore_ascii_case(b)
}

fn bytes(data: &NSData) -> Vec<u8> {
    data.to_vec()
}

/// An object as a dictionary's value.
fn any<T: Message>(object: Retained<T>) -> Retained<AnyObject> {
    // SAFETY: every Objective-C object is an AnyObject.
    unsafe { Retained::cast_unchecked(object) }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the delegate
    // does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "DexDropBleDelegate"]
    #[ivars = Arc<Shared>]
    struct Delegate;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signatures are CoreBluetooth's.
    unsafe impl CBPeripheralManagerDelegate for Delegate {
        #[unsafe(method(peripheralManagerDidUpdateState:))]
        fn peripheral_manager_did_update_state(&self, manager: &CBPeripheralManager) {
            // SAFETY: on the manager's queue.
            let state = unsafe { manager.state() };
            let shared = self.ivars();
            lock(&shared.state).manager_state = Some(state);
            shared.changed.notify_all();
            if state == CBManagerState::PoweredOn && lock(&shared.state).on {
                serve(manager);
            }
        }

        #[unsafe(method(peripheralManager:didReceiveReadRequest:))]
        fn did_receive_read(&self, manager: &CBPeripheralManager, request: &CBATTRequest) {
            // SAFETY: on the manager's queue, with the request it gave.
            unsafe {
                let central = request.central().identifier().UUIDString().to_string();
                let characteristic = request.characteristic();
                let state = lock(&self.ivars().state);
                let value = if same(&characteristic.UUID(), CARD_UUID) {
                    state.card.clone()
                } else {
                    state.answers.get(&central).cloned().unwrap_or_default()
                };
                drop(state);
                let offset = request.offset();
                if offset > value.len() {
                    manager.respondToRequest_withResult(request, CBATTError::InvalidOffset);
                    return;
                }
                request.setValue(Some(&NSData::with_bytes(&value[offset..])));
                manager.respondToRequest_withResult(request, CBATTError::Success);
            }
        }

        #[unsafe(method(peripheralManager:didReceiveWriteRequests:))]
        fn did_receive_writes(&self, manager: &CBPeripheralManager, requests: &NSArray<CBATTRequest>) {
            let shared = self.ivars();
            let mut asked = Vec::new();
            // SAFETY: on the manager's queue, with the requests it gave.
            unsafe {
                for request in requests.iter() {
                    if !same(&request.characteristic().UUID(), HANDOVER_UUID) {
                        manager.respondToRequest_withResult(&request, CBATTError::WriteNotPermitted);
                        return;
                    }
                    let central = request.central().identifier().UUIDString().to_string();
                    let value = request.value().map(|d| bytes(&d)).unwrap_or_default();
                    let mut state = lock(&shared.state);
                    state.answers.remove(&central);
                    let buffer = state.writes.entry(central.clone()).or_default();
                    if request.offset() == 0 {
                        buffer.clear();
                    }
                    buffer.extend_from_slice(&value);
                    if !asked.contains(&central) {
                        asked.push(central);
                    }
                }
                if let Some(first) = requests.firstObject() {
                    manager.respondToRequest_withResult(&first, CBATTError::Success);
                }
            }
            let mut state = lock(&shared.state);
            for central in asked {
                let request = state.writes.remove(&central).unwrap_or_default();
                state.next_id += 1;
                let id = state.next_id;
                state.asker.insert(id, central.clone());
                state.events.push_back(RadioEvent::Request { id, from: central, request });
            }
        }
    }

    // SAFETY: the signatures are CoreBluetooth's.
    unsafe impl CBCentralManagerDelegate for Delegate {
        #[unsafe(method(centralManagerDidUpdateState:))]
        fn central_manager_did_update_state(&self, central: &CBCentralManager) {
            // SAFETY: on the manager's queue.
            let state = unsafe { central.state() };
            let shared = self.ivars();
            if state == CBManagerState::PoweredOn && lock(&shared.state).on {
                scan(central);
            }
            shared.changed.notify_all();
        }

        #[unsafe(method(centralManager:didDiscoverPeripheral:advertisementData:RSSI:))]
        fn did_discover(
            &self,
            _central: &CBCentralManager,
            peripheral: &CBPeripheral,
            _data: &NSDictionary<NSString, AnyObject>,
            rssi: &NSNumber,
        ) {
            let shared = self.ivars();
            // SAFETY: on the manager's queue.
            let handle = unsafe { peripheral.identifier().UUIDString() }.to_string();
            lock(&shared.peripherals)
                .entry(handle.clone())
                .or_insert_with(|| OnQueue(peripheral.retain()));
            let mut state = lock(&shared.state);
            state.last_seen.insert(handle.clone(), Instant::now());
            // How strongly, for proximity (ADR-019); 127: not available.
            let dbm = rssi.shortValue();
            if dbm < 0 && state.card_of.contains_key(&handle) {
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
                let _ = shared.cards.send(handle);
            }
        }

        #[unsafe(method(centralManager:didConnectPeripheral:))]
        fn did_connect(&self, _central: &CBCentralManager, peripheral: &CBPeripheral) {
            self.step(peripheral, Step::Connected);
        }

        #[unsafe(method(centralManager:didFailToConnectPeripheral:error:))]
        fn did_fail_to_connect(
            &self,
            _central: &CBCentralManager,
            peripheral: &CBPeripheral,
            _error: Option<&NSError>,
        ) {
            self.step(peripheral, Step::Failed("no connection".into()));
        }

        #[unsafe(method(centralManager:didDisconnectPeripheral:error:))]
        fn did_disconnect(
            &self,
            _central: &CBCentralManager,
            peripheral: &CBPeripheral,
            _error: Option<&NSError>,
        ) {
            self.step(peripheral, Step::Failed("disconnected".into()));
        }
    }

    // SAFETY: the signatures are CoreBluetooth's.
    unsafe impl CBPeripheralDelegate for Delegate {
        #[unsafe(method(peripheral:didDiscoverServices:))]
        fn did_discover_services(&self, peripheral: &CBPeripheral, error: Option<&NSError>) {
            self.step(peripheral, if error.is_some() { Step::Failed("services".into()) } else { Step::Services });
        }

        #[unsafe(method(peripheral:didDiscoverCharacteristicsForService:error:))]
        fn did_discover_characteristics(
            &self,
            peripheral: &CBPeripheral,
            _service: &CBService,
            error: Option<&NSError>,
        ) {
            self.step(
                peripheral,
                if error.is_some() { Step::Failed("characteristics".into()) } else { Step::Characteristics },
            );
        }

        #[unsafe(method(peripheral:didUpdateValueForCharacteristic:error:))]
        fn did_update_value(
            &self,
            peripheral: &CBPeripheral,
            characteristic: &CBCharacteristic,
            error: Option<&NSError>,
        ) {
            let step = if error.is_some() {
                Step::Failed("read".into())
            } else {
                // SAFETY: on the manager's queue.
                Step::Value(unsafe { characteristic.value() }.map(|d| bytes(&d)).unwrap_or_default())
            };
            self.step(peripheral, step);
        }

        #[unsafe(method(peripheral:didWriteValueForCharacteristic:error:))]
        fn did_write_value(
            &self,
            peripheral: &CBPeripheral,
            _characteristic: &CBCharacteristic,
            error: Option<&NSError>,
        ) {
            self.step(peripheral, if error.is_some() { Step::Failed("write".into()) } else { Step::Written });
        }
    }
);

impl Delegate {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }

    /// Hands a step of an exchange to the thread waiting for it.
    fn step(&self, peripheral: &CBPeripheral, step: Step) {
        // SAFETY: on the manager's queue.
        let handle = unsafe { peripheral.identifier().UUIDString() }.to_string();
        if let Some(waiting) = lock(&self.ivars().state).waiting.get(&handle) {
            let _ = waiting.send(step);
        }
    }
}

/// Adds DexDrop's service and advertises it (no name: the card says it).
fn serve(manager: &CBPeripheralManager) {
    // SAFETY: on the manager's queue, with objects made here.
    unsafe {
        if manager.isAdvertising() {
            return;
        }
        manager.removeAllServices();
        let service = CBMutableService::initWithType_primary(
            CBMutableService::alloc(),
            &uuid(SERVICE_UUID),
            true,
        );
        let card = CBMutableCharacteristic::initWithType_properties_value_permissions(
            CBMutableCharacteristic::alloc(),
            &uuid(CARD_UUID),
            CBCharacteristicProperties::Read,
            None,
            CBAttributePermissions::Readable,
        );
        let handover = CBMutableCharacteristic::initWithType_properties_value_permissions(
            CBMutableCharacteristic::alloc(),
            &uuid(HANDOVER_UUID),
            CBCharacteristicProperties::Read | CBCharacteristicProperties::Write,
            None,
            CBAttributePermissions::Readable | CBAttributePermissions::Writeable,
        );
        let characteristics: Retained<NSArray<CBCharacteristic>> = NSArray::from_retained_slice(&[
            Retained::into_super(card),
            Retained::into_super(handover),
        ]);
        service.setCharacteristics(Some(&characteristics));
        manager.addService(&service);
        let uuids = NSArray::from_retained_slice(&[uuid(SERVICE_UUID)]);
        let data = NSDictionary::from_retained_objects(
            &[CBAdvertisementDataServiceUUIDsKey],
            &[any(uuids)],
        );
        manager.startAdvertising(Some(&data));
    }
}

/// Scans for DexDrop's service, every advertisement reported (so a device
/// still in range stays fresh).
fn scan(central: &CBCentralManager) {
    // SAFETY: on the manager's queue.
    unsafe {
        let uuids = NSArray::from_retained_slice(&[uuid(SERVICE_UUID)]);
        let options = NSDictionary::from_retained_objects(
            &[CBCentralManagerScanOptionAllowDuplicatesKey],
            &[any(NSNumber::new_bool(true))],
        );
        central.scanForPeripheralsWithServices_options(Some(&uuids), Some(&options));
    }
}

/// iPhones' and Macs' Bluetooth.
pub struct AppleRadio {
    shared: Arc<Shared>,
    queue: DispatchRetained<DispatchQueue>,
    managers: Arc<Mutex<Option<Managers>>>,
}

/// The managers and their delegate, kept together on the queue.
type Managers = OnQueue<(
    Retained<CBPeripheralManager>,
    Retained<CBCentralManager>,
    Retained<Delegate>,
)>;

impl std::fmt::Debug for AppleRadio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppleRadio")
    }
}

impl Default for AppleRadio {
    fn default() -> Self {
        let (cards, wanted) = mpsc::channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            peripherals: Mutex::new(HashMap::new()),
            cards,
        });
        let radio = AppleRadio {
            shared: shared.clone(),
            queue: DispatchQueue::new("dev.dexdrop.ble", None),
            managers: Arc::new(Mutex::new(None)),
        };
        // Cards are read one at a time, off the queue, with the same
        // managers.
        let reader = AppleRadio {
            shared,
            queue: radio.queue.clone(),
            managers: radio.managers.clone(),
        };
        std::thread::spawn(move || {
            while let Ok(handle) = wanted.recv() {
                let card = reader.ask(&handle, None).ok();
                let mut state = lock(&reader.shared.state);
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
        radio
    }
}

impl AppleRadio {
    /// Runs `work` on the radio's queue and returns what it returns.
    fn on_queue<R: Send>(&self, work: impl FnOnce() -> R + Send) -> R {
        let out = Mutex::new(None);
        self.queue.exec_sync(|| *lock(&out) = Some(work()));
        out.into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .expect("the queue ran the work")
    }

    /// Connects to the peripheral `handle` names, finds DexDrop's
    /// characteristic, then reads it (`request: None`), or writes `request`
    /// and reads the answer again until it is there.
    fn ask(&self, handle: &str, request: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let (tx, rx) = mpsc::channel();
        lock(&self.shared.state)
            .waiting
            .insert(handle.to_owned(), tx);
        let result = self.ask_with(handle, request, &rx);
        lock(&self.shared.state).waiting.remove(handle);
        // Disconnected whatever happened.
        let shared = self.shared.clone();
        let central = self.central();
        let handle = handle.to_owned();
        self.on_queue(move || {
            let central = central;
            if let (Some(central), Some(p)) = (central, lock(&shared.peripherals).get(&handle)) {
                // SAFETY: on the queue.
                unsafe { central.0.cancelPeripheralConnection(&p.0) };
            }
        });
        result
    }

    fn central(&self) -> Option<OnQueue<Retained<CBCentralManager>>> {
        lock(&self.managers)
            .as_ref()
            .map(|m| OnQueue(m.0.1.clone()))
    }

    fn ask_with(
        &self,
        handle: &str,
        request: Option<&[u8]>,
        rx: &mpsc::Receiver<Step>,
    ) -> Result<Vec<u8>, String> {
        let next = |what: &str| match rx.recv_timeout(STEP) {
            Ok(Step::Failed(why)) => Err(format!("{what}: {why}")),
            Ok(step) => Ok(step),
            Err(_) => Err(format!("{what} timed out")),
        };
        let central = self.central().ok_or("Bluetooth is not running.")?;
        let shared = self.shared.clone();
        let target = handle.to_owned();
        let delegate = lock(&self.managers)
            .as_ref()
            .map(|m| OnQueue(m.0.2.clone()));
        let connected = self.on_queue(move || {
            let (central, delegate) = (central, delegate);
            let peripherals = lock(&shared.peripherals);
            let Some(p) = peripherals.get(&target) else {
                return false;
            };
            // SAFETY: on the queue.
            unsafe {
                if let Some(delegate) = &delegate {
                    p.0.setDelegate(Some(ProtocolObject::from_ref(&*delegate.0)));
                }
                central.0.connectPeripheral_options(&p.0, None);
            }
            true
        });
        if !connected {
            return Err("The device is out of Bluetooth range.".into());
        }
        next("connecting")?;
        self.with_peripheral(handle, |p| unsafe {
            p.discoverServices(Some(&NSArray::from_retained_slice(&[uuid(SERVICE_UUID)])));
        });
        next("services")?;
        let wanted = if request.is_some() {
            HANDOVER_UUID
        } else {
            CARD_UUID
        };
        self.with_peripheral(handle, |p| unsafe {
            if let Some(service) = service_of(p) {
                p.discoverCharacteristics_forService(
                    Some(&NSArray::from_retained_slice(&[uuid(wanted)])),
                    &service,
                );
            }
        });
        next("characteristics")?;
        let read = |radio: &AppleRadio| -> Result<Vec<u8>, String> {
            radio.with_peripheral(handle, |p| unsafe {
                if let Some(c) = characteristic_of(p, wanted) {
                    p.readValueForCharacteristic(&c);
                }
            });
            match next("reading")? {
                Step::Value(value) => Ok(value),
                _ => Err("an unexpected answer".into()),
            }
        };
        let Some(request) = request else {
            return read(self);
        };
        let request = request.to_vec();
        self.with_peripheral(handle, move |p| unsafe {
            if let Some(c) = characteristic_of(p, HANDOVER_UUID) {
                p.writeValue_forCharacteristic_type(
                    &NSData::with_bytes(&request),
                    &c,
                    CBCharacteristicWriteType::WithResponse,
                );
            }
        });
        next("writing")?;
        // Hosting a network for the transfer takes a few seconds: the
        // answer is read again until it is there.
        let deadline = Instant::now() + HANDOVER_TIMEOUT;
        while Instant::now() < deadline {
            let answer = read(self)?;
            if !answer.is_empty() {
                return Ok(answer);
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        Err("no answer in time".into())
    }

    /// Runs `work` with the peripheral `handle` names, on the queue.
    fn with_peripheral(&self, handle: &str, work: impl FnOnce(&CBPeripheral) + Send) {
        let shared = self.shared.clone();
        let handle = handle.to_owned();
        self.on_queue(move || {
            if let Some(p) = lock(&shared.peripherals).get(&handle) {
                work(&p.0);
            }
        });
    }
}

/// DexDrop's service on a connected peripheral.
///
/// # Safety
/// On the radio's queue.
unsafe fn service_of(p: &CBPeripheral) -> Option<Retained<CBService>> {
    // SAFETY: the caller is on the queue.
    unsafe { p.services()?.iter().find(|s| same(&s.UUID(), SERVICE_UUID)) }
}

/// The characteristic `id` of DexDrop's service on a connected peripheral.
///
/// # Safety
/// On the radio's queue.
unsafe fn characteristic_of(p: &CBPeripheral, id: &str) -> Option<Retained<CBCharacteristic>> {
    // SAFETY: the caller is on the queue.
    unsafe {
        service_of(p)?
            .characteristics()?
            .iter()
            .find(|c| same(&c.UUID(), id))
    }
}

impl Radio for AppleRadio {
    fn start(&self, card: &Card) -> Result<(), String> {
        {
            let mut state = lock(&self.shared.state);
            state.card = card.encode();
            state.on = true;
        }
        let mut managers = lock(&self.managers);
        if managers.is_none() {
            let shared = self.shared.clone();
            let queue = self.queue.clone();
            *managers = Some(self.on_queue(move || {
                let delegate = Delegate::new(shared);
                // SAFETY: made on the queue they report to; the delegate is
                // kept with them.
                unsafe {
                    let object = ProtocolObject::from_ref(&*delegate);
                    let peripheral = CBPeripheralManager::initWithDelegate_queue(
                        CBPeripheralManager::alloc(),
                        Some(object),
                        Some(&queue),
                    );
                    let object = ProtocolObject::from_ref(&*delegate);
                    // With Bluetooth off, the system's own alert offers to
                    // turn it on (Settings or Control Center): DexDrop
                    // shows none of its own (ADR-021).
                    let options = NSDictionary::from_retained_objects(
                        &[CBCentralManagerOptionShowPowerAlertKey],
                        &[any(NSNumber::new_bool(true))],
                    );
                    let central = CBCentralManager::initWithDelegate_queue_options(
                        CBCentralManager::alloc(),
                        Some(object),
                        Some(&queue),
                        Some(&options),
                    );
                    OnQueue((peripheral, central, delegate))
                }
            }));
        } else if let Some(m) = managers.as_ref() {
            // Running already: advertising and scanning start again (a
            // new card, Bluetooth back on).
            let both = OnQueue((m.0.0.clone(), m.0.1.clone()));
            self.on_queue(move || unsafe {
                let both = both;
                if both.0.0.state() == CBManagerState::PoweredOn {
                    both.0.0.stopAdvertising();
                    serve(&both.0.0);
                }
                if both.0.1.state() == CBManagerState::PoweredOn {
                    scan(&both.0.1);
                }
            });
        }
        drop(managers);
        // The first answer about Bluetooth's state (the system may ask the
        // user first): powered on, or why not.
        let state = lock(&self.shared.state);
        let (state, _) = self
            .shared
            .changed
            .wait_timeout_while(state, Duration::from_secs(3), |s| {
                matches!(
                    s.manager_state,
                    None | Some(CBManagerState::Unknown) | Some(CBManagerState::Resetting)
                )
            })
            .unwrap_or_else(|e| e.into_inner());
        match state.manager_state {
            Some(CBManagerState::PoweredOn) | None | Some(CBManagerState::Unknown) => Ok(()),
            Some(CBManagerState::PoweredOff) => Err("Bluetooth is off.".into()),
            Some(CBManagerState::Unauthorized) => {
                Err("DexDrop may not use Bluetooth: allow it in Settings.".into())
            }
            Some(CBManagerState::Unsupported) => {
                Err("This device has no Bluetooth Low Energy.".into())
            }
            Some(_) => Err("Bluetooth is not ready.".into()),
        }
    }

    fn stop(&self) {
        lock(&self.shared.state).on = false;
        if let Some(m) = lock(&self.managers).as_ref() {
            let both = OnQueue((m.0.0.clone(), m.0.1.clone()));
            self.on_queue(move || unsafe {
                let both = both;
                both.0.0.stopAdvertising();
                both.0.0.removeAllServices();
                both.0.1.stopScan();
            });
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
        if let Some(central) = state.asker.remove(&id) {
            state.answers.insert(central, answer.to_vec());
        }
    }

    fn exchange(&self, handle: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        self.ask(handle, Some(request))
            .map_err(|why| format!("The device did not answer over Bluetooth ({why})."))
    }
}
