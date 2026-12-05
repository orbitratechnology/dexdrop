package dev.dexdrop;

import android.Manifest;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.net.wifi.aware.AttachCallback;
import android.net.wifi.aware.DiscoverySessionCallback;
import android.net.wifi.aware.PeerHandle;
import android.net.wifi.aware.PublishConfig;
import android.net.wifi.aware.PublishDiscoverySession;
import android.net.wifi.aware.SubscribeConfig;
import android.net.wifi.aware.SubscribeDiscoverySession;
import android.net.wifi.aware.WifiAwareManager;
import android.net.wifi.aware.WifiAwareSession;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Wi-Fi Aware as a way to find devices (Android 10+ with the hardware;
 * docs/CONNECTIVITY.md 4.4b, ADR-019): DexDrop's service is published with
 * the device's card as its service-specific information and subscribed to,
 * so two Android phones find each other with Bluetooth off and no network
 * in common. The handover (the same sealed request and answer as over
 * Bluetooth, crates/dexdrop-net/src/ble.rs) goes as Aware messages, cut to
 * their size; the files then go over the Aware data path the answer
 * carries (DirectLinkBridge's {@code hostAware}/{@code joinAware}).
 *
 * <p>Made by the Rust radio (src/ble/aware.rs), which reads what happened
 * with {@link #poll}, in the lines BleBridge uses: {@code seen handle card},
 * {@code lost handle}, {@code req id handle bytes},
 * {@code dist handle mm at}, {@code on}, {@code off}, and last
 * {@code now at}. Handles start with {@code aware:}; bytes are hex.
 *
 * <p>Build with scripts/build-nsd-dex.sh.
 */
public final class AwareBridge {
    private static final String TAG = "DexDropAware";
    private static final char SEP = '\u0001';
    private static final String SERVICE = "dexdrop";
    /** A device not heard from for this long is gone (before Android 14,
     *  which says when one is lost). */
    private static final long LOST_MS = 60_000;
    /** How often the subscription starts again before Android 14, so a
     *  device still there is found again (discovery reports each once). */
    private static final long RENEW_MS = 25_000;
    /** Message frames: kind (Q request, A answer), exchange id (4), index,
     *  count, then the bytes. */
    private static final int HEADER = 7;
    private static final long SEND_STEP_MS = 5_000;

    private final Context context;
    private final WifiAwareManager manager;
    private final Handler handler;
    private final LinkedBlockingQueue<String> events = new LinkedBlockingQueue<>();
    private final AtomicInteger nextMessage = new AtomicInteger(1);
    private final AtomicInteger nextExchange = new AtomicInteger(1);
    private final Object lock = new Object();

    private WifiAwareSession session;
    private PublishDiscoverySession publishing;
    private SubscribeDiscoverySession subscribing;
    private SubscribeDiscoverySession near;
    private byte[] card;
    private long renewedAt;
    private BroadcastReceiver watch;

    // What the subscription found, by handle.
    private final Map<String, PeerHandle> peers = new HashMap<>();
    private final Map<String, String> cardOf = new HashMap<>();
    private final Map<String, Long> lastSeen = new HashMap<>();

    // Messages being put together, by peer and exchange.
    private final Map<String, byte[][]> parts = new HashMap<>();
    // Requests received (the publishing side), by request id.
    private final Map<Long, PeerHandle> askers = new HashMap<>();
    private final Map<Long, Integer> askerExchange = new HashMap<>();
    /** The session each request came in on: its answer goes back on it
     *  (a handle means nothing to another session). */
    private final Map<Long, android.net.wifi.aware.DiscoverySession> askerSession =
            new HashMap<>();
    private long nextRequest = 1;
    // Answers awaited (the subscribing side), by exchange id.
    private final Map<Integer, BlockingQueue<byte[]>> awaiting = new HashMap<>();
    // Messages sent, awaiting their outcome, by message id.
    private final Map<Integer, BlockingQueue<Boolean>> sending = new HashMap<>();

    /** The bridge the Rust side made, for {@link #yieldWifi}. */
    private static volatile AwareBridge instance;
    /** Wi-Fi Direct needs the radio: Aware waits until it is done. */
    private static volatile boolean yielded;

    /**
     * Gives the Wi-Fi radio to Wi-Fi Direct ({@code true}) or takes it back.
     * Most phones' Wi-Fi cannot run Aware and a Wi-Fi Direct group at once:
     * Android answers "busy" to a group while Aware holds the radio.
     * Stopping says {@code off} to the Rust side; giving it back says
     * {@code on}, which starts Aware again.
     */
    static void yieldWifi(boolean yield) {
        if (yielded == yield) {
            return;
        }
        yielded = yield;
        AwareBridge bridge = instance;
        if (bridge == null) {
            return;
        }
        Log.i(TAG, yield ? "stopping for Wi-Fi Direct" : "Wi-Fi Direct is done");
        if (yield) {
            // Requests still to be answered keep the session that answers
            // them a moment (at most 5 s): closing it would leave those
            // devices waiting out their whole handover.
            bridge.awaitAnswers(5_000);
            bridge.stopSessions();
        }
        bridge.events.offer(yield ? "off" : "on");
    }

    /** Whether Aware runs and holds the radio (not yielded to Wi-Fi Direct). */
    static boolean holdsRadio() {
        return instance != null && !yielded;
    }

    /** Waits up to {@code ms} for the requests received to be answered. */
    private void awaitAnswers(long ms) {
        long until = SystemClock.elapsedRealtime() + ms;
        while (SystemClock.elapsedRealtime() < until) {
            synchronized (lock) {
                if (askers.isEmpty()) {
                    return;
                }
            }
            try {
                Thread.sleep(100);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public AwareBridge(Context context) {
        instance = this;
        this.context = context;
        this.manager = Build.VERSION.SDK_INT >= 29
                ? (WifiAwareManager) context.getSystemService(Context.WIFI_AWARE_SERVICE)
                : null;
        HandlerThread thread = new HandlerThread("DexDropAware");
        thread.start();
        this.handler = new Handler(thread.getLooper());
    }

    private boolean allowed(String permission) {
        return context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }

    /** Why Aware cannot be used now, or null. */
    private String unusable() {
        if (manager == null
                || !context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_WIFI_AWARE)) {
            return "This device has no Wi-Fi Aware.";
        }
        String permission = Build.VERSION.SDK_INT >= 33
                ? "android.permission.NEARBY_WIFI_DEVICES"
                : Manifest.permission.ACCESS_FINE_LOCATION;
        if (!allowed(permission)) {
            return "Wi-Fi Aware is not allowed.";
        }
        if (!manager.isAvailable()) {
            return "Wi-Fi Aware is off (Wi-Fi off, or a hotspot on).";
        }
        if (yielded) {
            return "Wi-Fi Aware waits while a Wi-Fi Direct link runs.";
        }
        return null;
    }

    /** Ranging (how far a device is) needs fine location, which DexDrop
     *  asks for only before Android 13; without it, Bluetooth's signal
     *  says how close. */
    private boolean canRange() {
        return Build.VERSION.SDK_INT >= 29
                && context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_WIFI_RTT)
                && allowed(Manifest.permission.ACCESS_FINE_LOCATION);
    }

    /** Publishes {@code cardHex} and subscribes; empty when running, else
     *  why not. */
    public synchronized String start(String cardHex) {
        follow();
        String why = unusable();
        if (why != null) {
            return why;
        }
        byte[] wanted = unhex(cardHex);
        synchronized (lock) {
            if (session != null && java.util.Arrays.equals(wanted, card)) {
                return "";
            }
        }
        stopSessions();
        card = wanted;
        try {
            WifiAwareSession s = attach();
            if (s == null) {
                return "Wi-Fi Aware did not start.";
            }
            int max = manager.getCharacteristics() != null
                    ? manager.getCharacteristics().getMaxServiceSpecificInfoLength()
                    : 255;
            if (card.length > max) {
                return "The card is too long for Wi-Fi Aware (" + card.length + " > " + max + ").";
            }
            publish(s);
            subscribe(s);
            if (canRange()) {
                subscribeNear(s);
            }
            renewedAt = SystemClock.elapsedRealtime();
        } catch (SecurityException | IllegalStateException | InterruptedException e) {
            stopSessions();
            return "Wi-Fi Aware could not start: " + e.getMessage();
        }
        return "";
    }

    public synchronized String stop() {
        stopSessions();
        return "";
    }

    /** One line for diagnostics: whether Aware can run, and what runs. */
    public String status() {
        String why = unusable();
        synchronized (lock) {
            return "aware=" + (why != null ? "\"" + why + "\"" : session != null ? "running" : "stopped")
                    + " published=" + (publishing != null ? "yes" : "no")
                    + " subscribed=" + (subscribing != null ? "yes" : "no")
                    + " devices=" + cardOf.size();
        }
    }

    private void stopSessions() {
        synchronized (lock) {
            for (Object s : new Object[] {publishing, subscribing, near}) {
                if (s != null) {
                    try {
                        ((android.net.wifi.aware.DiscoverySession) s).close();
                    } catch (RuntimeException e) {
                        Log.w(TAG, "close: " + e);
                    }
                }
            }
            publishing = null;
            subscribing = null;
            near = null;
            if (session != null) {
                try {
                    session.close();
                } catch (RuntimeException e) {
                    Log.w(TAG, "close session: " + e);
                }
            }
            session = null;
            for (String handle : cardOf.keySet()) {
                events.offer("lost" + SEP + handle);
            }
            peers.clear();
            cardOf.clear();
            lastSeen.clear();
        }
    }

    /** What happened since the last call, one event a line. */
    public String poll() {
        long now = SystemClock.elapsedRealtime();
        boolean renew = false;
        synchronized (lock) {
            if (Build.VERSION.SDK_INT < 34) {
                Iterator<Map.Entry<String, Long>> it = lastSeen.entrySet().iterator();
                while (it.hasNext()) {
                    Map.Entry<String, Long> seen = it.next();
                    if (now - seen.getValue() > LOST_MS) {
                        it.remove();
                        peers.remove(seen.getKey());
                        if (cardOf.remove(seen.getKey()) != null) {
                            events.offer("lost" + SEP + seen.getKey());
                        }
                    }
                }
                // Not while an exchange waits for its answer on the
                // subscription: closing it would lose the answer.
                renew = session != null && now - renewedAt > RENEW_MS && awaiting.isEmpty();
            }
        }
        if (renew) {
            renew();
        }
        StringBuilder out = new StringBuilder();
        String event;
        while ((event = events.poll()) != null) {
            out.append(event).append('\n');
        }
        out.append("now").append(SEP).append(now).append('\n');
        return out.toString();
    }

    /** Before Android 14: the subscription starts again, so the devices
     *  still there are found again (each with a new handle; the old ones
     *  are lost once no longer heard). */
    private synchronized void renew() {
        WifiAwareSession s;
        synchronized (lock) {
            s = session;
            if (subscribing != null) {
                subscribing.close();
                subscribing = null;
            }
            renewedAt = SystemClock.elapsedRealtime();
        }
        if (s != null) {
            try {
                subscribe(s);
            } catch (SecurityException | IllegalStateException | InterruptedException e) {
                Log.w(TAG, "renew: " + e);
            }
        }
    }

    // ------------------------------------------------------------ discovery

    private void publish(WifiAwareSession s) throws InterruptedException {
        PublishConfig.Builder builder = new PublishConfig.Builder()
                .setServiceName(SERVICE)
                .setServiceSpecificInfo(card);
        if (canRange()) {
            builder.setRangingEnabled(true);
        }
        final CountDownLatch done = new CountDownLatch(1);
        final PublishDiscoverySession[] mine = {null};
        s.publish(builder.build(), new DiscoverySessionCallback() {
            @Override public void onPublishStarted(PublishDiscoverySession p) {
                synchronized (lock) {
                    publishing = p;
                    mine[0] = p;
                }
                done.countDown();
            }

            @Override public void onSessionConfigFailed() {
                done.countDown();
            }

            @Override public void onMessageReceived(PeerHandle peer, byte[] message) {
                received(peer, message, mine[0]);
            }

            @Override public void onMessageSendSucceeded(int id) {
                sent(id, true);
            }

            @Override public void onMessageSendFailed(int id) {
                sent(id, false);
            }
        }, handler);
        done.await(10, TimeUnit.SECONDS);
        synchronized (lock) {
            if (publishing == null) {
                throw new IllegalStateException("Wi-Fi Aware did not publish");
            }
        }
    }

    private void subscribe(WifiAwareSession s) throws InterruptedException {
        SubscribeConfig config = new SubscribeConfig.Builder().setServiceName(SERVICE).build();
        final CountDownLatch done = new CountDownLatch(1);
        s.subscribe(config, new DiscoverySessionCallback() {
            @Override public void onSubscribeStarted(SubscribeDiscoverySession sub) {
                synchronized (lock) {
                    subscribing = sub;
                }
                done.countDown();
            }

            @Override public void onSessionConfigFailed() {
                done.countDown();
            }

            @Override public void onServiceDiscovered(
                    PeerHandle peer, byte[] info, List<byte[]> filter) {
                found(peer, info);
            }

            @Override public void onServiceLost(PeerHandle peer, int reason) {
                lost(peer);
            }

            @Override public void onMessageReceived(PeerHandle peer, byte[] message) {
                received(peer, message, null);
            }

            @Override public void onMessageSendSucceeded(int id) {
                sent(id, true);
            }

            @Override public void onMessageSendFailed(int id) {
                sent(id, false);
            }
        }, handler);
        done.await(10, TimeUnit.SECONDS);
        synchronized (lock) {
            if (subscribing == null) {
                throw new IllegalStateException("Wi-Fi Aware did not subscribe");
            }
        }
    }

    /** A second subscription, for devices within 30 cm: how far each is
     *  (ADR-019). Its peer handles are its own; the card says which device
     *  of the first subscription it is. */
    private void subscribeNear(WifiAwareSession s) throws InterruptedException {
        SubscribeConfig config = new SubscribeConfig.Builder()
                .setServiceName(SERVICE)
                .setMaxDistanceMm(300)
                .build();
        s.subscribe(config, new DiscoverySessionCallback() {
            @Override public void onSubscribeStarted(SubscribeDiscoverySession sub) {
                synchronized (lock) {
                    near = sub;
                }
            }

            @Override public void onServiceDiscoveredWithinRange(
                    PeerHandle peer, byte[] info, List<byte[]> filter, int distanceMm) {
                String text = hex(info);
                long at = SystemClock.elapsedRealtime();
                synchronized (lock) {
                    for (Map.Entry<String, String> e : cardOf.entrySet()) {
                        if (e.getValue().equals(text)) {
                            events.offer("dist" + SEP + e.getKey() + SEP + distanceMm + SEP + at);
                        }
                    }
                }
            }
        }, handler);
    }

    private static String handleOf(PeerHandle peer) {
        return "aware:" + Integer.toHexString(peer.hashCode());
    }

    private void found(PeerHandle peer, byte[] info) {
        if (info == null || info.length == 0) {
            return;
        }
        String handle = handleOf(peer);
        String text = hex(info);
        synchronized (lock) {
            peers.put(handle, peer);
            lastSeen.put(handle, SystemClock.elapsedRealtime());
            if (!text.equals(cardOf.put(handle, text))) {
                events.offer("seen" + SEP + handle + SEP + text);
            }
        }
    }

    private void lost(PeerHandle peer) {
        String handle = handleOf(peer);
        synchronized (lock) {
            peers.remove(handle);
            lastSeen.remove(handle);
            if (cardOf.remove(handle) != null) {
                events.offer("lost" + SEP + handle);
            }
        }
    }

    // ------------------------------------------------------------ the handover

    /** Writes the request {@code requestHex} to the device {@code handle}
     *  reaches and returns the answer's hex, or {@code !} and why there is
     *  none, waiting at most {@code timeoutMs}. */
    public String exchange(String handle, String requestHex, String timeoutMs) {
        PeerHandle peer;
        SubscribeDiscoverySession sub;
        synchronized (lock) {
            peer = peers.get(handle);
            sub = subscribing;
        }
        if (peer == null || sub == null) {
            return "!The device is out of Wi-Fi Aware range.";
        }
        int exchange = nextExchange.getAndIncrement();
        BlockingQueue<byte[]> answer = new ArrayBlockingQueue<>(1);
        synchronized (lock) {
            awaiting.put(exchange, answer);
        }
        try {
            if (!send(sub, peer, (byte) 'Q', exchange, unhex(requestHex))) {
                return "!The request could not be sent over Wi-Fi Aware.";
            }
            byte[] got = answer.poll(Long.parseLong(timeoutMs), TimeUnit.MILLISECONDS);
            return got == null ? "!The device did not answer over Wi-Fi Aware." : hex(got);
        } catch (InterruptedException | NumberFormatException e) {
            return "!" + e;
        } finally {
            synchronized (lock) {
                awaiting.remove(exchange);
            }
        }
    }

    /** Answers request {@code id} with {@code answerHex}. */
    public String respond(String id, String answerHex) {
        PeerHandle peer;
        Integer exchange;
        android.net.wifi.aware.DiscoverySession on;
        synchronized (lock) {
            long key = Long.parseLong(id);
            peer = askers.remove(key);
            exchange = askerExchange.remove(key);
            on = askerSession.remove(key);
        }
        if (peer == null || exchange == null || on == null) {
            return "";
        }
        try {
            send(on, peer, (byte) 'A', exchange, unhex(answerHex));
        } catch (InterruptedException | RuntimeException e) {
            // The session closed meanwhile (Wi-Fi off, given to Wi-Fi
            // Direct): the device's handover goes another way.
            Log.w(TAG, "respond: " + e);
        }
        return "";
    }

    /** Sends {@code bytes} in frames, one after the other, each once
     *  Android says the last arrived. */
    private boolean send(android.net.wifi.aware.DiscoverySession session, PeerHandle peer,
            byte kind, int exchange, byte[] bytes) throws InterruptedException {
        int max = 255;
        if (manager.getCharacteristics() != null) {
            max = Math.min(max, manager.getCharacteristics().getMaxServiceSpecificInfoLength());
        }
        int chunk = Math.max(16, max - HEADER);
        int count = Math.max(1, (bytes.length + chunk - 1) / chunk);
        if (count > 255) {
            return false;
        }
        for (int i = 0; i < count; i++) {
            int from = i * chunk;
            int to = Math.min(bytes.length, from + chunk);
            byte[] frame = new byte[HEADER + (to - from)];
            frame[0] = kind;
            frame[1] = (byte) (exchange >>> 24);
            frame[2] = (byte) (exchange >>> 16);
            frame[3] = (byte) (exchange >>> 8);
            frame[4] = (byte) exchange;
            frame[5] = (byte) i;
            frame[6] = (byte) count;
            System.arraycopy(bytes, from, frame, HEADER, to - from);
            boolean ok = false;
            for (int attempt = 0; attempt < 3 && !ok; attempt++) {
                int id = nextMessage.getAndIncrement();
                BlockingQueue<Boolean> outcome = new ArrayBlockingQueue<>(1);
                synchronized (lock) {
                    sending.put(id, outcome);
                }
                session.sendMessage(peer, id, frame);
                Boolean result = outcome.poll(SEND_STEP_MS, TimeUnit.MILLISECONDS);
                synchronized (lock) {
                    sending.remove(id);
                }
                ok = Boolean.TRUE.equals(result);
            }
            if (!ok) {
                return false;
            }
        }
        return true;
    }

    private void sent(int id, boolean ok) {
        BlockingQueue<Boolean> outcome;
        synchronized (lock) {
            outcome = sending.get(id);
        }
        if (outcome != null) {
            outcome.offer(ok);
        }
    }

    /** A frame arrived: once its message is whole, a request goes to the
     *  Rust side ({@code published}: on the publishing session, which
     *  answers it), an answer to the exchange waiting for it. */
    private void received(PeerHandle peer, byte[] frame,
            android.net.wifi.aware.DiscoverySession publishedOn) {
        boolean published = publishedOn != null;
        if (frame == null || frame.length < HEADER) {
            return;
        }
        byte kind = frame[0];
        int exchange = ((frame[1] & 0xff) << 24) | ((frame[2] & 0xff) << 16)
                | ((frame[3] & 0xff) << 8) | (frame[4] & 0xff);
        int index = frame[5] & 0xff;
        int count = frame[6] & 0xff;
        if (count == 0 || index >= count) {
            return;
        }
        String key = peer.hashCode() + "/" + (char) kind + "/" + exchange;
        byte[] whole = null;
        synchronized (lock) {
            byte[][] got = parts.get(key);
            if (got == null || got.length != count) {
                got = new byte[count][];
                parts.put(key, got);
            }
            got[index] = java.util.Arrays.copyOfRange(frame, HEADER, frame.length);
            boolean complete = true;
            for (byte[] part : got) {
                complete &= part != null;
            }
            if (complete) {
                parts.remove(key);
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                for (byte[] part : got) {
                    out.write(part, 0, part.length);
                }
                whole = out.toByteArray();
            }
        }
        if (whole == null) {
            return;
        }
        if (kind == 'Q' && published) {
            long id;
            synchronized (lock) {
                id = nextRequest++;
                askers.put(id, peer);
                askerExchange.put(id, exchange);
                askerSession.put(id, publishedOn);
            }
            events.offer("req" + SEP + id + SEP + handleOf(peer) + SEP + hex(whole));
        } else if (kind == 'A' && !published) {
            BlockingQueue<byte[]> answer;
            synchronized (lock) {
                answer = awaiting.get(exchange);
            }
            if (answer != null) {
                answer.offer(whole);
            }
        }
    }

    // ------------------------------------------------------------ helpers

    private WifiAwareSession attach() throws InterruptedException {
        synchronized (lock) {
            if (session != null) {
                return session;
            }
        }
        final WifiAwareSession[] got = {null};
        final CountDownLatch done = new CountDownLatch(1);
        manager.attach(new AttachCallback() {
            @Override public void onAttached(WifiAwareSession s) {
                got[0] = s;
                done.countDown();
            }

            @Override public void onAttachFailed() {
                done.countDown();
            }

            @Override public void onAwareSessionTerminated() {
                synchronized (lock) {
                    session = null;
                }
                events.offer("off");
            }
        }, handler);
        done.await(10, TimeUnit.SECONDS);
        synchronized (lock) {
            session = got[0];
            return session;
        }
    }

    /** Aware coming and going (Wi-Fi on or off, a hotspot): said once
     *  followed, so the Rust side starts it again or waits. */
    private void follow() {
        if (watch != null || manager == null) {
            return;
        }
        watch = new BroadcastReceiver() {
            @Override public void onReceive(Context c, Intent intent) {
                boolean on = manager.isAvailable();
                if (!on) {
                    stopSessions();
                }
                events.offer(on ? "on" : "off");
            }
        };
        try {
            context.registerReceiver(watch,
                    new IntentFilter(WifiAwareManager.ACTION_WIFI_AWARE_STATE_CHANGED));
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot follow Wi-Fi Aware's state: " + e);
        }
    }

    private static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) {
            out.append(Character.forDigit((b >> 4) & 0xf, 16)).append(Character.forDigit(b & 0xf, 16));
        }
        return out.toString();
    }

    private static byte[] unhex(String text) {
        int n = text.length() / 2;
        byte[] out = new byte[n];
        for (int i = 0; i < n; i++) {
            out[i] = (byte) Integer.parseInt(text.substring(2 * i, 2 * i + 2), 16);
        }
        return out;
    }
}
