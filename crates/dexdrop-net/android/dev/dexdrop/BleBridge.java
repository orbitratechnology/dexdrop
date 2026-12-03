package dev.dexdrop;

import android.Manifest;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothGatt;
import android.bluetooth.BluetoothGattCallback;
import android.bluetooth.BluetoothGattCharacteristic;
import android.bluetooth.BluetoothGattServer;
import android.bluetooth.BluetoothGattServerCallback;
import android.bluetooth.BluetoothGattService;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
import android.bluetooth.le.AdvertiseCallback;
import android.bluetooth.le.AdvertiseData;
import android.bluetooth.le.AdvertiseSettings;
import android.bluetooth.le.BluetoothLeAdvertiser;
import android.bluetooth.le.BluetoothLeScanner;
import android.bluetooth.le.ScanCallback;
import android.bluetooth.le.ScanFilter;
import android.bluetooth.le.ScanResult;
import android.bluetooth.le.ScanSettings;
import android.bluetooth.BluetoothAdapter;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.ParcelUuid;
import android.os.SystemClock;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;

/**
 * DexDrop's Bluetooth Low Energy (crates/dexdrop-net/src/ble.rs): it
 * advertises DexDrop's service, scans for other devices advertising it,
 * and serves two characteristics, the card (read) and the handover (write a
 * request, read the answer). Bluetooth carries a few hundred bytes, never
 * the files.
 *
 * <p>Made by the Rust radio (src/ble/android.rs), which reads what happened
 * with {@link #poll}: lines of fields separated by U+0001,
 * {@code seen handle card}, {@code lost handle},
 * {@code req id handle bytes}, {@code rssi handle dBm at} (a device whose
 * card was read heard again, at {@code SystemClock.elapsedRealtime()}) and
 * last {@code now at}, the time of the poll; bytes are hex.
 *
 * <p>Build with scripts/build-nsd-dex.sh.
 */
public final class BleBridge {
    private static final String TAG = "DexDropBle";
    private static final char SEP = '\u0001';
    /** A device not heard from for this long is gone. */
    private static final long LOST_MS = 30_000;
    /** A card that could not be read is tried again after this long. */
    private static final long RETRY_MS = 20_000;
    private static final long STEP_MS = 10_000;
    private static final byte[] EMPTY = new byte[0];

    private final Context context;
    private final BluetoothManager manager;
    private final LinkedBlockingQueue<String> events = new LinkedBlockingQueue<>();
    private final AtomicLong nextId = new AtomicLong(1);
    /** Reads cards one at a time: Android handles few GATT connections at once. */
    private final ExecutorService cards = Executors.newSingleThreadExecutor();

    private UUID service;
    private UUID cardUuid;
    private UUID handoverUuid;
    private volatile byte[] card = EMPTY;
    private BluetoothGattServer server;
    private BluetoothLeAdvertiser advertiser;
    private BluetoothLeScanner scanner;
    private AdvertiseCallback advertising;
    private ScanCallback scanning;
    /** The app looks for a device brought close (ADR-019): scanning and
     *  advertising as often as Android allows, rather than balanced. */
    private boolean seeking;
    /** Bluetooth turning on or off, followed once the radio was started. */
    private BroadcastReceiver adapterWatch;

    // What the scanner knows, by device address.
    private final Map<String, Long> lastSeen = new HashMap<>();
    private final Map<String, String> cardOf = new HashMap<>();
    private final Map<String, Long> failedAt = new HashMap<>();
    private final Set<String> reading = new HashSet<>();

    // What the server holds, by device address.
    private final Map<String, byte[]> answers = new HashMap<>();
    private final Map<String, ByteArrayOutputStream> writes = new HashMap<>();
    private final Map<Long, String> asker = new HashMap<>();

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public BleBridge(Context context) {
        this.context = context;
        this.manager = (BluetoothManager) context.getSystemService(Context.BLUETOOTH_SERVICE);
    }

    private boolean allowed(String permission) {
        return context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }

    /** Why Bluetooth cannot be used now, or null. */
    private String unusable() {
        if (manager == null || manager.getAdapter() == null
                || !context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)) {
            return "This device has no Bluetooth Low Energy.";
        }
        if (Build.VERSION.SDK_INT >= 31) {
            if (!allowed(Manifest.permission.BLUETOOTH_SCAN)
                    || !allowed(Manifest.permission.BLUETOOTH_ADVERTISE)
                    || !allowed(Manifest.permission.BLUETOOTH_CONNECT)) {
                return "DexDrop may not use Bluetooth: allow Nearby devices.";
            }
        } else if (!allowed(Manifest.permission.ACCESS_FINE_LOCATION)) {
            return "DexDrop may not scan for Bluetooth devices: allow Location.";
        }
        if (!manager.getAdapter().isEnabled()) {
            return "Bluetooth is off.";
        }
        return null;
    }

    private static byte[] unhex(String text) {
        byte[] out = new byte[text.length() / 2];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) Integer.parseInt(text.substring(2 * i, 2 * i + 2), 16);
        }
        return out;
    }

    private static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) {
            out.append(Character.forDigit((b >> 4) & 0xf, 16)).append(Character.forDigit(b & 0xf, 16));
        }
        return out.toString();
    }

    // ------------------------------------------------------------ lifecycle

    /** Advertises and serves the card, and scans; empty, or why it cannot. */
    public synchronized String start(String serviceUuid, String cardId, String handoverId, String cardHex) {
        card = unhex(cardHex);
        watchAdapter();
        String why = unusable();
        if (why != null) {
            stop();
            if (manager != null && manager.getAdapter() != null && !manager.getAdapter().isEnabled()) {
                askToEnable();
            }
            return why;
        }
        service = UUID.fromString(serviceUuid);
        cardUuid = UUID.fromString(cardId);
        handoverUuid = UUID.fromString(handoverId);
        try {
            if (server == null) {
                serve();
            }
            if (advertising == null) {
                advertise();
            }
            if (scanning == null) {
                scan();
            }
        } catch (SecurityException | IllegalStateException e) {
            stop();
            return "Bluetooth could not start: " + e.getMessage();
        }
        return "";
    }

    public synchronized String stop() {
        try {
            if (advertiser != null && advertising != null) {
                advertiser.stopAdvertising(advertising);
            }
            if (scanner != null && scanning != null) {
                scanner.stopScan(scanning);
            }
            if (server != null) {
                server.close();
            }
        } catch (SecurityException | IllegalStateException e) {
            Log.w(TAG, "stop: " + e);
        }
        advertising = null;
        scanning = null;
        server = null;
        synchronized (lastSeen) {
            for (String address : cardOf.keySet()) {
                events.offer("lost" + SEP + address);
            }
            lastSeen.clear();
            cardOf.clear();
            failedAt.clear();
        }
        return "";
    }

    /** How long after asking to turn Bluetooth on DexDrop does not ask again. */
    private static final long ASK_AGAIN_MS = 20L * 60 * 60 * 1000;

    /**
     * Asks Android to turn Bluetooth on: its own dialog, one tap ("Allow").
     * Apps cannot turn it on themselves since Android 13. Asked when the
     * radio starts with Bluetooth off, at most once in {@link #ASK_AGAIN_MS},
     * so someone who keeps it off is not asked at every launch.
     */
    private void askToEnable() {
        if (Build.VERSION.SDK_INT >= 31 && !allowed(Manifest.permission.BLUETOOTH_CONNECT)) {
            return;
        }
        SharedPreferences prefs = context.getSharedPreferences("dexdrop.ble", Context.MODE_PRIVATE);
        long now = System.currentTimeMillis();
        if (now - prefs.getLong("askedToEnable", 0) < ASK_AGAIN_MS) {
            return;
        }
        prefs.edit().putLong("askedToEnable", now).apply();
        try {
            context.startActivity(new Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            Log.i(TAG, "asked to turn Bluetooth on");
        } catch (RuntimeException e) {
            Log.w(TAG, "could not ask to turn Bluetooth on: " + e);
        }
    }

    /**
     * Follows Bluetooth turning on and off: the engine is told at once
     * ({@code on} / {@code off} lines), rather than on its next retry, and
     * what the radio held is let go when it goes off.
     */
    private void watchAdapter() {
        if (adapterWatch != null) {
            return;
        }
        adapterWatch = new BroadcastReceiver() {
            @Override public void onReceive(Context c, Intent intent) {
                int state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR);
                if (state == BluetoothAdapter.STATE_ON) {
                    events.offer("on");
                } else if (state == BluetoothAdapter.STATE_OFF) {
                    stop();
                    events.offer("off");
                }
            }
        };
        try {
            context.registerReceiver(adapterWatch, new IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED));
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot follow Bluetooth's state: " + e);
        }
    }

    /** What happened since the last call, one event a line. */
    public String poll() {
        long now = System.currentTimeMillis();
        synchronized (lastSeen) {
            Iterator<Map.Entry<String, Long>> it = lastSeen.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<String, Long> seen = it.next();
                if (now - seen.getValue() > LOST_MS) {
                    it.remove();
                    if (cardOf.remove(seen.getKey()) != null) {
                        events.offer("lost" + SEP + seen.getKey());
                    }
                }
            }
        }
        StringBuilder out = new StringBuilder();
        String event;
        while ((event = events.poll()) != null) {
            out.append(event).append('\n');
        }
        out.append("now").append(SEP).append(SystemClock.elapsedRealtime()).append('\n');
        return out.toString();
    }

    /** {@code "1"}: scan and advertise at low latency (a device brought
     *  close is heard within a fraction of a second); {@code "0"}: balanced.
     *  Both are started again in the new mode when running. */
    public synchronized String seeking(String on) {
        boolean wanted = "1".equals(on);
        if (wanted == seeking) {
            return "";
        }
        seeking = wanted;
        try {
            if (scanner != null && scanning != null) {
                scanner.stopScan(scanning);
                scanning = null;
                scan();
            }
            if (advertiser != null && advertising != null) {
                advertiser.stopAdvertising(advertising);
                advertising = null;
                advertise();
            }
        } catch (SecurityException | IllegalStateException e) {
            Log.w(TAG, "seeking: " + e);
        }
        return "";
    }

    // ------------------------------------------------------------ advertising and scanning

    private void advertise() {
        advertiser = manager.getAdapter().getBluetoothLeAdvertiser();
        if (advertiser == null) {
            throw new IllegalStateException("this device cannot advertise");
        }
        AdvertiseSettings settings = new AdvertiseSettings.Builder()
                .setAdvertiseMode(seeking
                        ? AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY
                        : AdvertiseSettings.ADVERTISE_MODE_BALANCED)
                .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
                .setConnectable(true)
                .setTimeout(0)
                .build();
        // No name: the card says it, to the devices that read it.
        AdvertiseData data = new AdvertiseData.Builder()
                .setIncludeDeviceName(false)
                .addServiceUuid(new ParcelUuid(service))
                .build();
        advertising = new AdvertiseCallback() {
            @Override public void onStartFailure(int errorCode) {
                Log.w(TAG, "advertising failed: " + errorCode);
            }
        };
        advertiser.startAdvertising(settings, data, advertising);
    }

    private void scan() {
        scanner = manager.getAdapter().getBluetoothLeScanner();
        if (scanner == null) {
            throw new IllegalStateException("this device cannot scan");
        }
        List<ScanFilter> filters = new ArrayList<>();
        filters.add(new ScanFilter.Builder().setServiceUuid(new ParcelUuid(service)).build());
        ScanSettings settings = new ScanSettings.Builder()
                .setScanMode(seeking
                        ? ScanSettings.SCAN_MODE_LOW_LATENCY
                        : ScanSettings.SCAN_MODE_BALANCED)
                .build();
        scanning = new ScanCallback() {
            @Override public void onScanResult(int callbackType, ScanResult result) {
                seen(result.getDevice(), result.getRssi(), result.getTimestampNanos());
            }

            @Override public void onBatchScanResults(List<ScanResult> results) {
                for (ScanResult r : results) {
                    seen(r.getDevice(), r.getRssi(), r.getTimestampNanos());
                }
            }

            @Override public void onScanFailed(int errorCode) {
                Log.w(TAG, "scan failed: " + errorCode);
            }
        };
        scanner.startScan(filters, settings, scanning);
    }

    /** A device advertising DexDrop: its card is read once; once read, how
     *  strongly it is heard ({@code rssi} dBm, at {@code nanos} since boot)
     *  goes to the Rust side for proximity (ADR-019). */
    private void seen(BluetoothDevice device, int rssi, long nanos) {
        String address = device.getAddress();
        long now = System.currentTimeMillis();
        synchronized (lastSeen) {
            lastSeen.put(address, now);
            if (cardOf.containsKey(address) && rssi < 0) {
                events.offer("rssi" + SEP + address + SEP + rssi + SEP + (nanos / 1_000_000));
            }
            if (cardOf.containsKey(address) || reading.contains(address)) {
                return;
            }
            Long failed = failedAt.get(address);
            if (failed != null && now - failed < RETRY_MS) {
                return;
            }
            reading.add(address);
        }
        cards.execute(() -> {
            byte[] value = null;
            try {
                value = new Client(device).read(cardUuid);
            } catch (Exception e) {
                Log.i(TAG, "card of " + address + ": " + e.getMessage());
            }
            synchronized (lastSeen) {
                reading.remove(address);
                if (value == null || value.length == 0) {
                    failedAt.put(address, System.currentTimeMillis());
                    return;
                }
                String text = hex(value);
                if (!text.equals(cardOf.put(address, text))) {
                    events.offer("seen" + SEP + address + SEP + text);
                }
            }
        });
    }

    // ------------------------------------------------------------ the server

    private void serve() {
        server = manager.openGattServer(context, new BluetoothGattServerCallback() {
            @Override
            public void onCharacteristicReadRequest(BluetoothDevice device, int requestId, int offset,
                    BluetoothGattCharacteristic characteristic) {
                byte[] value;
                if (cardUuid.equals(characteristic.getUuid())) {
                    value = card;
                } else {
                    synchronized (answers) {
                        byte[] answer = answers.get(device.getAddress());
                        value = answer == null ? EMPTY : answer;
                    }
                }
                respond(device, requestId, offset, value);
            }

            @Override
            public void onCharacteristicWriteRequest(BluetoothDevice device, int requestId,
                    BluetoothGattCharacteristic characteristic, boolean preparedWrite, boolean responseNeeded,
                    int offset, byte[] value) {
                String address = device.getAddress();
                boolean ok = handoverUuid.equals(characteristic.getUuid()) && value != null;
                if (ok) {
                    synchronized (answers) {
                        answers.remove(address);
                        if (preparedWrite) {
                            ByteArrayOutputStream buffer = writes.get(address);
                            if (buffer == null || offset == 0) {
                                buffer = new ByteArrayOutputStream();
                                writes.put(address, buffer);
                            }
                            buffer.write(value, 0, value.length);
                        }
                    }
                    if (!preparedWrite) {
                        asked(address, value);
                    }
                }
                if (responseNeeded) {
                    sendResponse(device, requestId,
                            ok ? BluetoothGatt.GATT_SUCCESS : BluetoothGatt.GATT_WRITE_NOT_PERMITTED, offset, value);
                }
            }

            @Override
            public void onExecuteWrite(BluetoothDevice device, int requestId, boolean execute) {
                ByteArrayOutputStream buffer;
                synchronized (answers) {
                    buffer = writes.remove(device.getAddress());
                }
                if (execute && buffer != null) {
                    asked(device.getAddress(), buffer.toByteArray());
                }
                sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null);
            }
        });
        if (server == null) {
            throw new IllegalStateException("no GATT server");
        }
        BluetoothGattService gatt = new BluetoothGattService(service, BluetoothGattService.SERVICE_TYPE_PRIMARY);
        gatt.addCharacteristic(new BluetoothGattCharacteristic(cardUuid,
                BluetoothGattCharacteristic.PROPERTY_READ, BluetoothGattCharacteristic.PERMISSION_READ));
        gatt.addCharacteristic(new BluetoothGattCharacteristic(handoverUuid,
                BluetoothGattCharacteristic.PROPERTY_READ | BluetoothGattCharacteristic.PROPERTY_WRITE,
                BluetoothGattCharacteristic.PERMISSION_READ | BluetoothGattCharacteristic.PERMISSION_WRITE));
        server.addService(gatt);
    }

    private void asked(String address, byte[] request) {
        long id = nextId.getAndIncrement();
        synchronized (answers) {
            asker.put(id, address);
        }
        events.offer("req" + SEP + id + SEP + address + SEP + hex(request));
    }

    private void respond(BluetoothDevice device, int requestId, int offset, byte[] value) {
        if (offset > value.length) {
            sendResponse(device, requestId, BluetoothGatt.GATT_INVALID_OFFSET, offset, null);
        } else {
            sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, offset,
                    Arrays.copyOfRange(value, offset, value.length));
        }
    }

    private void sendResponse(BluetoothDevice device, int requestId, int status, int offset, byte[] value) {
        BluetoothGattServer s = server;
        if (s == null) return;
        try {
            s.sendResponse(device, requestId, status, offset, value);
        } catch (SecurityException e) {
            Log.w(TAG, "response: " + e);
        }
    }

    /** The answer to request {@code id}, read by the device that asked. */
    public String respond(String id, String answerHex) {
        synchronized (answers) {
            String address = asker.remove(Long.parseLong(id));
            if (address != null) {
                answers.put(address, unhex(answerHex));
            }
        }
        return "";
    }

    // ------------------------------------------------------------ the client

    /**
     * Writes a handover request to the device at {@code address} and reads
     * its answer (asked again until it is there): its hex, or {@code !} and
     * why there is none.
     */
    public String exchange(String address, String requestHex, String timeoutMs) {
        String why = unusable();
        if (why != null) {
            return "!" + why;
        }
        long deadline = System.currentTimeMillis() + Long.parseLong(timeoutMs);
        try {
            BluetoothDevice device = manager.getAdapter().getRemoteDevice(address);
            byte[] answer = new Client(device).ask(handoverUuid, unhex(requestHex), deadline);
            return hex(answer);
        } catch (Exception e) {
            return "!The device did not answer over Bluetooth (" + e.getMessage() + ").";
        }
    }

    /** One GATT connection to a device, its steps done one at a time. */
    private final class Client extends BluetoothGattCallback {
        private final BluetoothDevice device;
        private final LinkedBlockingQueue<Object> results = new LinkedBlockingQueue<>();
        private BluetoothGatt gatt;

        Client(BluetoothDevice device) {
            this.device = device;
        }

        private Object next(String what) throws Exception {
            Object result = results.poll(STEP_MS, TimeUnit.MILLISECONDS);
            if (result == null) throw new Exception(what + " timed out");
            if (result instanceof Exception) throw (Exception) result;
            return result;
        }

        private BluetoothGattCharacteristic open(UUID characteristic) throws Exception {
            gatt = device.connectGatt(context, false, this, BluetoothDevice.TRANSPORT_LE);
            if (gatt == null) throw new Exception("no connection");
            next("connecting");
            if (gatt.requestMtu(512)) {
                next("the MTU");
            }
            if (!gatt.discoverServices()) throw new Exception("no service discovery");
            next("service discovery");
            BluetoothGattService s = gatt.getService(service);
            if (s == null) throw new Exception("no DexDrop service");
            BluetoothGattCharacteristic c = s.getCharacteristic(characteristic);
            if (c == null) throw new Exception("no characteristic");
            return c;
        }

        private void close() {
            if (gatt == null) return;
            try {
                gatt.disconnect();
                gatt.close();
            } catch (SecurityException e) {
                Log.w(TAG, "close: " + e);
            }
        }

        @SuppressWarnings("deprecation")
        private byte[] readOnce(BluetoothGattCharacteristic c) throws Exception {
            if (!gatt.readCharacteristic(c)) throw new Exception("read refused");
            return (byte[]) next("reading");
        }

        byte[] read(UUID characteristic) throws Exception {
            try {
                return readOnce(open(characteristic));
            } finally {
                close();
            }
        }

        @SuppressWarnings("deprecation")
        byte[] ask(UUID characteristic, byte[] request, long deadline) throws Exception {
            try {
                BluetoothGattCharacteristic c = open(characteristic);
                c.setWriteType(BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT);
                boolean writing;
                if (Build.VERSION.SDK_INT >= 33) {
                    writing = gatt.writeCharacteristic(c, request,
                            BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) == BluetoothGatt.GATT_SUCCESS;
                } else {
                    c.setValue(request);
                    writing = gatt.writeCharacteristic(c);
                }
                if (!writing) throw new Exception("write refused");
                next("writing");
                // Hosting a network for the transfer takes a few seconds:
                // the answer is read again until it is there.
                while (System.currentTimeMillis() < deadline) {
                    byte[] answer = readOnce(c);
                    if (answer.length > 0) return answer;
                    Thread.sleep(400);
                }
                throw new Exception("no answer in time");
            } finally {
                close();
            }
        }

        @Override
        public void onConnectionStateChange(BluetoothGatt g, int status, int newState) {
            if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                results.offer("connected");
            } else {
                results.offer(new Exception("disconnected (" + status + ")"));
            }
        }

        @Override
        public void onMtuChanged(BluetoothGatt g, int mtu, int status) {
            results.offer("mtu");
        }

        @Override
        public void onServicesDiscovered(BluetoothGatt g, int status) {
            results.offer(status == BluetoothGatt.GATT_SUCCESS ? "services" : new Exception("services " + status));
        }

        @Override
        @SuppressWarnings("deprecation")
        public void onCharacteristicRead(BluetoothGatt g, BluetoothGattCharacteristic c, int status) {
            // Android 13+ calls the overload with the value instead.
            if (Build.VERSION.SDK_INT >= 33) return;
            byte[] value = c.getValue();
            results.offer(status == BluetoothGatt.GATT_SUCCESS
                    ? (value == null ? EMPTY : value) : new Exception("read " + status));
        }

        @Override
        public void onCharacteristicRead(BluetoothGatt g, BluetoothGattCharacteristic c, byte[] value, int status) {
            results.offer(status == BluetoothGatt.GATT_SUCCESS
                    ? (value == null ? EMPTY : value) : new Exception("read " + status));
        }

        @Override
        public void onCharacteristicWrite(BluetoothGatt g, BluetoothGattCharacteristic c, int status) {
            results.offer(status == BluetoothGatt.GATT_SUCCESS ? "written" : new Exception("write " + status));
        }
    }
}
