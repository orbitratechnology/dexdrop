package dev.dexdrop;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.LinkProperties;
import android.net.NetworkRequest;
import android.net.TransportInfo;
import android.net.wifi.WifiManager;
import android.net.wifi.aware.AttachCallback;
import android.net.wifi.aware.DiscoverySessionCallback;
import android.net.wifi.aware.PeerHandle;
import android.net.wifi.aware.PublishConfig;
import android.net.wifi.aware.PublishDiscoverySession;
import android.net.wifi.aware.SubscribeConfig;
import android.net.wifi.aware.SubscribeDiscoverySession;
import android.net.wifi.aware.WifiAwareManager;
import android.net.wifi.aware.WifiAwareNetworkInfo;
import android.net.wifi.aware.WifiAwareNetworkSpecifier;
import android.net.wifi.aware.WifiAwareSession;
import android.net.wifi.WifiNetworkSpecifier;
import android.net.wifi.p2p.WifiP2pConfig;
import android.net.wifi.p2p.WifiP2pGroup;
import android.net.wifi.p2p.WifiP2pInfo;
import android.net.wifi.p2p.WifiP2pManager;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Build;
import android.os.Handler;
import android.os.SystemClock;
import android.provider.Settings;
import android.widget.Toast;
import android.os.Looper;
import android.util.Log;
import java.net.Inet6Address;
import java.net.NetworkInterface;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * DexDrop's direct link on Android (docs/CONNECTIVITY.md 4.3): hosting a
 * Wi-Fi Direct group with credentials made for one transfer, which other
 * devices join as an ordinary WPA2 network, and joining such a network with
 * {@link WifiNetworkSpecifier}; and Wi-Fi Aware (Android 10+ with the
 * hardware): publishing a service for one transfer, and finding one and
 * opening a data path to it, with no access point and no system prompt.
 *
 * <p>Made by the Rust side (crates/dexdrop-net/src/direct/android.rs), which
 * calls these methods from its own threads; they block until Android
 * answers. Every method returns text: {@code ok} and its fields, or
 * {@code error} and why, separated by newlines. A missing permission is
 * {@code error\npermission}: the app asks for it before hosting
 * ({@code NEARBY_WIFI_DEVICES} from Android 13, fine location before).
 *
 * <p>A joined network has no internet and is not the process's default:
 * the Rust side binds its sockets to it with the network's handle
 * ({@code android_setsocknetwork}).
 *
 * <p>Build with scripts/build-nsd-dex.sh.
 */
public final class DirectLinkBridge {
    private static final String TAG = "DexDropDirect";

    private final Context context;
    private final WifiP2pManager p2p;
    private final Object lock = new Object();
    private WifiP2pManager.Channel channel;
    /** Joined networks by their handle, with the request that holds each. */
    private final Map<String, ConnectivityManager.NetworkCallback> joined = new HashMap<>();
    /** Wi-Fi Aware: the attached session, the service published, the data
     *  paths it serves, and the subscriptions of joined data paths. */
    private WifiAwareSession aware;
    private PublishDiscoverySession publishing;
    private final List<ConnectivityManager.NetworkCallback> served = new ArrayList<>();
    /** The devices the published service made a data path ready for: a
     *  repeated "join" (the answer was lost) is answered again, not served
     *  twice. */
    private final java.util.Set<PeerHandle> servedPeers = new java.util.HashSet<>();
    private final Map<String, SubscribeDiscoverySession> subscriptions = new HashMap<>();
    private final Handler main = new Handler(Looper.getMainLooper());
    /** Wi-Fi Direct: a phone is in one group at a time, which it hosts
     *  ({@code host}) or joined ({@code client}: {@code clientSsid}, used by
     *  {@code clientUses} transfers); null for none (ADR-020). Hosting never
     *  removes a group joined, and leaving never removes one hosted. */
    private String role;
    private String clientSsid;
    private int clientUses;

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public DirectLinkBridge(Context context) {
        this.context = context.getApplicationContext();
        this.p2p = (WifiP2pManager) this.context.getSystemService(Context.WIFI_P2P_SERVICE);
    }

    /** {@code host,join}, each present when this device can do it. */
    public String capabilities() {
        boolean host = p2p != null
                && context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_WIFI_DIRECT);
        boolean join = Build.VERSION.SDK_INT >= 29;
        return (host ? "host" : "") + "," + (join ? "join" : "");
    }

    /**
     * Hosts a Wi-Fi Direct group named {@code ssid} with {@code passphrase}
     * on {@code band} ({@code 5} or {@code 2.4}); before Android 10 the
     * system chooses all three. Returns {@code ok}, the name, the
     * passphrase, the band and this device's address in the group.
     */
    public String host(String ssid, String passphrase, String band) {
        try {
            if (p2p == null) {
                return "error\nThis device has no Wi-Fi Direct.";
            }
            String off = wifiReady();
            if (off != null) {
                return "error\n" + off;
            }
            if (!permitted()) {
                return "error\npermission";
            }
            synchronized (lock) {
                if ("client".equals(role)) {
                    return "error\nThis phone is in another device's Wi-Fi Direct group.";
                }
            }
            long began = SystemClock.elapsedRealtime();
            // A group left from before (this app's, hosted) goes first.
            final WifiP2pManager.Channel old = channel();
            await(l -> p2p.removeGroup(old, l), 5);
            String failure;
            String used = band;
            if (Build.VERSION.SDK_INT >= 29) {
                WifiP2pConfig.Builder builder = new WifiP2pConfig.Builder()
                        .setNetworkName(ssid)
                        .setPassphrase(passphrase)
                        .enablePersistentMode(false);
                if ("5".equals(band)) {
                    builder.setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_5GHZ);
                } else if ("2.4".equals(band)) {
                    builder.setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_2GHZ);
                }
                final WifiP2pConfig config = builder.build();
                failure = whenReady("createGroup", (c, l) -> p2p.createGroup(c, config, l));
            } else {
                failure = whenReady("createGroup", (c, l) -> p2p.createGroup(c, l));
                used = "auto";
            }
            if (failure != null) {
                Log.w(TAG, "createGroup on " + band + ": " + failure);
                // 2.4 GHz follows a 5 GHz refusal (direct/android.rs), unless
                // Wi-Fi Direct is taken: the radio stays with it till then.
                if (!"5".equals(band) || failure.contains("in use by something else")) {
                    AwareBridge.yieldWifi(false);
                }
                return "error\n" + failure;
            }
            final WifiP2pManager.Channel ch = channel();
            // The group forms moments after Android accepted it (a second
            // or two); a 5 GHz group that has not formed in 8 s will not,
            // and 2.4 GHz is tried then.
            int tries = "5".equals(band) ? 32 : 40;
            for (int i = 0; i < tries; i++) {
                WifiP2pGroup group = groupInfo(ch);
                WifiP2pInfo info = connectionInfo(ch);
                if (group != null && group.isGroupOwner() && info != null && info.groupFormed
                        && info.groupOwnerAddress != null) {
                    Log.i(TAG, "hosting " + group.getNetworkName() + " on " + used + " after "
                            + (SystemClock.elapsedRealtime() - began) + " ms");
                    synchronized (lock) {
                        role = "host";
                    }
                    return "ok\n" + group.getNetworkName() + "\n" + group.getPassphrase() + "\n"
                            + used + "\n" + info.groupOwnerAddress.getHostAddress();
                }
                Thread.sleep(250);
            }
            synchronized (lock) {
                role = "host";
            }
            // 2.4 GHz is tried next: the radio stays with Wi-Fi Direct
            // (given back to Aware in between, it answers "busy" again).
            if ("5".equals(band)) {
                synchronized (lock) {
                    role = null;
                }
                removeGroup();
            } else {
                stop();
            }
            return "error\nThe direct link did not come up.";
        } catch (SecurityException e) {
            AwareBridge.yieldWifi(false);
            return "error\npermission";
        } catch (Exception e) {
            Log.w(TAG, "host", e);
            AwareBridge.yieldWifi(false);
            return "error\n" + e;
        }
    }

    /** Stops hosting; Wi-Fi Aware may have the radio again. A group this
     *  phone joined is left alone ({@link #leaveGroup} leaves it). */
    public String stop() {
        synchronized (lock) {
            if ("client".equals(role)) {
                return "ok";
            }
            role = null;
        }
        try {
            removeGroup();
            return "ok";
        } catch (Exception e) {
            return "error\n" + e;
        } finally {
            AwareBridge.yieldWifi(false);
        }
    }

    /** Removes this phone's Wi-Fi Direct group, keeping the radio as it is. */
    private void removeGroup() throws InterruptedException {
        if (p2p != null) {
            final WifiP2pManager.Channel ch = channel();
            await(l -> p2p.removeGroup(ch, l), 5);
        }
    }

    /**
     * Joins the WPA2 network {@code ssid} (Android 10+): the system asks the
     * user once. Returns {@code ok} and the network's handle, which binds
     * sockets to it and leaves it ({@link #leave}).
     */
    public String join(String ssid, String passphrase) {
        if (Build.VERSION.SDK_INT < 29) {
            return "error\nJoining a direct link needs Android 10 or later.";
        }
        try {
            String off = wifiReady();
            if (off != null) {
                return "error\n" + off;
            }
            long began = SystemClock.elapsedRealtime();
            ConnectivityManager cm =
                    (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
            WifiNetworkSpecifier spec = new WifiNetworkSpecifier.Builder()
                    .setSsid(ssid)
                    .setWpa2Passphrase(passphrase)
                    .build();
            NetworkRequest request = new NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                    .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                    .setNetworkSpecifier(spec)
                    .build();
            final Network[] got = {null};
            final CountDownLatch done = new CountDownLatch(1);
            ConnectivityManager.NetworkCallback callback = new ConnectivityManager.NetworkCallback() {
                @Override public void onAvailable(Network network) {
                    got[0] = network;
                    done.countDown();
                }

                @Override public void onUnavailable() {
                    done.countDown();
                }
            };
            // The user picks the network in the system's dialog: a minute.
            cm.requestNetwork(request, callback, 60_000);
            if (!done.await(65, TimeUnit.SECONDS) || got[0] == null) {
                try {
                    cm.unregisterNetworkCallback(callback);
                } catch (Exception ignored) {
                    // Already released by the timeout.
                }
                return "error\nThe direct link was not joined (declined, or out of range).";
            }
            String handle = Long.toString(got[0].getNetworkHandle());
            synchronized (lock) {
                joined.put(handle, callback);
            }
            Log.i(TAG, "joined " + ssid + " after " + (SystemClock.elapsedRealtime() - began)
                    + " ms (with the system's dialog)");
            return "ok\n" + handle;
        } catch (SecurityException e) {
            return "error\npermission";
        } catch (Exception e) {
            Log.w(TAG, "join", e);
            return "error\n" + e;
        }
    }

    /**
     * Joins another phone's Wi-Fi Direct group {@code ssid} as a Wi-Fi Direct
     * client, with the credentials its invitation carries (Android 10+): no
     * system dialog and no scan for a network to pick, unlike
     * {@link #join}. {@code band} ({@code 5}, {@code 2.4} or empty) is where
     * to look for it. Returns {@code ok}, {@code group} and the group
     * owner's address; {@link #leaveGroup} leaves it. An error lets the
     * caller fall back to {@link #join}.
     */
    public String joinGroup(String ssid, String passphrase, String band) {
        if (Build.VERSION.SDK_INT < 29 || p2p == null) {
            return "error\nThis device cannot join a Wi-Fi Direct group by its name.";
        }
        try {
            String off = wifiReady();
            if (off != null) {
                return "error\n" + off;
            }
            if (!permitted()) {
                return "error\npermission";
            }
            synchronized (lock) {
                if ("host".equals(role)) {
                    // Its own group stays: the caller joins as a station.
                    return "error\nThis phone hosts its own Wi-Fi Direct group.";
                }
                if ("client".equals(role)) {
                    if (!ssid.equals(clientSsid)) {
                        return "error\nThis phone is in another Wi-Fi Direct group.";
                    }
                    // Already in it (a send and a take over the same group).
                    WifiP2pInfo info = connectionInfo(channel());
                    if (info != null && info.groupFormed && !info.isGroupOwner
                            && info.groupOwnerAddress != null) {
                        clientUses++;
                        return "ok\ngroup\n" + info.groupOwnerAddress.getHostAddress();
                    }
                    role = null;
                }
            }
            long began = SystemClock.elapsedRealtime();
            WifiP2pConfig.Builder builder = new WifiP2pConfig.Builder()
                    .setNetworkName(ssid)
                    .setPassphrase(passphrase)
                    .enablePersistentMode(false);
            if ("5".equals(band)) {
                builder.setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_5GHZ);
            } else if ("2.4".equals(band)) {
                builder.setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_2GHZ);
            }
            final WifiP2pConfig config = builder.build();
            String failure = whenReady("connect", (c, l) -> p2p.connect(c, config, l));
            if (failure != null) {
                Log.w(TAG, "joinGroup " + ssid + ": " + failure);
                AwareBridge.yieldWifi(false);
                return "error\n" + failure;
            }
            final WifiP2pManager.Channel ch = channel();
            for (int i = 0; i < 100; i++) {
                WifiP2pInfo info = connectionInfo(ch);
                if (info != null && info.groupFormed && !info.isGroupOwner
                        && info.groupOwnerAddress != null) {
                    Log.i(TAG, "joined " + ssid + " as a Wi-Fi Direct client after "
                            + (SystemClock.elapsedRealtime() - began) + " ms");
                    synchronized (lock) {
                        role = "client";
                        clientSsid = ssid;
                        clientUses = 1;
                    }
                    return "ok\ngroup\n" + info.groupOwnerAddress.getHostAddress();
                }
                Thread.sleep(250);
            }
            await(l -> p2p.cancelConnect(ch, l), 5);
            await(l -> p2p.removeGroup(ch, l), 5);
            AwareBridge.yieldWifi(false);
            return "error\nThe Wi-Fi Direct group was not joined (out of range?).";
        } catch (SecurityException e) {
            AwareBridge.yieldWifi(false);
            return "error\npermission";
        } catch (Exception e) {
            Log.w(TAG, "joinGroup", e);
            AwareBridge.yieldWifi(false);
            return "error\n" + e;
        }
    }

    /** Leaves a group {@link #joinGroup} joined, once no transfer uses it;
     *  never one this phone hosts. */
    public String leaveGroup() {
        synchronized (lock) {
            if (!"client".equals(role)) {
                return "ok";
            }
            if (--clientUses > 0) {
                return "ok";
            }
            role = null;
            clientSsid = null;
        }
        try {
            removeGroup();
            return "ok";
        } catch (Exception e) {
            return "error\n" + e;
        } finally {
            AwareBridge.yieldWifi(false);
        }
    }

    /**
     * Null when Wi-Fi is on. Otherwise Android's Wi-Fi panel (Android 10+:
     * one switch, over the app; apps cannot turn Wi-Fi on themselves), with
     * a line saying why, and a wait of up to a minute for it to come on:
     * the transfer then goes on by itself. Else why not.
     */
    private String wifiReady() throws InterruptedException {
        WifiManager wifi = (WifiManager) context.getSystemService(Context.WIFI_SERVICE);
        if (wifi == null || wifi.isWifiEnabled()) {
            return null;
        }
        main.post(() -> Toast.makeText(context,
                "Turn on Wi-Fi so DexDrop can connect directly. No Wi-Fi network is needed.",
                Toast.LENGTH_LONG).show());
        try {
            Intent panel = Build.VERSION.SDK_INT >= 29
                    ? new Intent(Settings.Panel.ACTION_WIFI)
                    : new Intent(Settings.ACTION_WIFI_SETTINGS);
            context.startActivity(panel.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (RuntimeException e) {
            Log.w(TAG, "could not show the Wi-Fi panel: " + e);
        }
        for (int i = 0; i < 240; i++) {
            if (wifi.isWifiEnabled()) {
                // Wi-Fi Direct is ready a moment after Wi-Fi.
                Thread.sleep(1500);
                return null;
            }
            Thread.sleep(250);
        }
        return "Turn on Wi-Fi to connect directly.";
    }

    /** Leaves a network {@link #join} joined. */
    public String leave(String handle) {
        ConnectivityManager.NetworkCallback callback;
        SubscribeDiscoverySession subscription;
        synchronized (lock) {
            callback = joined.remove(handle);
            subscription = subscriptions.remove(handle);
        }
        if (subscription != null) {
            subscription.close();
        }
        if (callback != null) {
            ConnectivityManager cm =
                    (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
            try {
                cm.unregisterNetworkCallback(callback);
            } catch (Exception e) {
                Log.w(TAG, "leave", e);
            }
        }
        return "ok";
    }

    // ------------------------------------------------------------ Wi-Fi Aware

    /** {@code yes} when Wi-Fi Aware can be used now (Android 10+, the
     *  hardware, and Aware available: Wi-Fi on, no hotspot in the way). */
    public String awareAvailable() {
        if (Build.VERSION.SDK_INT < 29
                || !context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_WIFI_AWARE)) {
            return "no";
        }
        WifiAwareManager manager =
                (WifiAwareManager) context.getSystemService(Context.WIFI_AWARE_SERVICE);
        return manager != null && manager.isAvailable() && permitted() ? "yes" : "no";
    }

    /**
     * Publishes the Wi-Fi Aware service {@code service}: each device that
     * finds it and says so gets a data path secured with {@code passphrase}.
     * Returns {@code ok}, the service, the passphrase, {@code aware} and
     * {@code fe80::} (the data paths' addresses are link-local).
     */
    public String hostAware(String service, String passphrase) {
        if (Build.VERSION.SDK_INT < 29) {
            return "error\nWi-Fi Aware needs Android 10 or later.";
        }
        try {
            if (!permitted()) {
                return "error\npermission";
            }
            stopAware();
            final PublishDiscoverySession[] got = {null};
            // Twice: a session kept from before Wi-Fi went off and on is
            // dead (Android before 14 does not say so) and publishes
            // nothing; a fresh one does.
            for (int attempt = 0; attempt < 2 && got[0] == null; attempt++) {
                if (attempt > 0) {
                    dropAware();
                }
                WifiAwareSession session = attach();
                if (session == null) {
                    return "error\nWi-Fi Aware is not available now.";
                }
                final CountDownLatch done = new CountDownLatch(1);
                PublishConfig config = new PublishConfig.Builder().setServiceName(service).build();
                session.publish(config, new DiscoverySessionCallback() {
                    @Override public void onPublishStarted(PublishDiscoverySession started) {
                        got[0] = started;
                        done.countDown();
                    }

                    @Override public void onSessionConfigFailed() {
                        done.countDown();
                    }

                    @Override public void onMessageReceived(PeerHandle peer, byte[] message) {
                        serve(got[0], peer, passphrase);
                    }
                }, main);
                done.await(10, TimeUnit.SECONDS);
            }
            if (got[0] == null) {
                return "error\nWi-Fi Aware did not publish.";
            }
            synchronized (lock) {
                publishing = got[0];
            }
            Log.i(TAG, "publishing " + service + " over Wi-Fi Aware");
            return "ok\n" + service + "\n" + passphrase + "\naware\nfe80::";
        } catch (SecurityException e) {
            return "error\npermission";
        } catch (Exception e) {
            Log.w(TAG, "hostAware", e);
            return "error\n" + e;
        }
    }

    /**
     * A data path for a device that found the published service and said
     * "join": this side's network request first, then "ready" back. Android
     * turns down a data path the initiator asks for before the responder's
     * request exists, so the joining side asks only once it reads "ready"
     * ({@link #joinAware}).
     */
    private void serve(PublishDiscoverySession session, PeerHandle peer, String passphrase) {
        if (session == null || Build.VERSION.SDK_INT < 29) {
            return;
        }
        try {
            boolean fresh;
            synchronized (lock) {
                fresh = servedPeers.add(peer);
            }
            if (fresh) {
                ConnectivityManager cm =
                        (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
                NetworkRequest request = new NetworkRequest.Builder()
                        .addTransportType(NetworkCapabilities.TRANSPORT_WIFI_AWARE)
                        .setNetworkSpecifier(new WifiAwareNetworkSpecifier.Builder(session, peer)
                                .setPskPassphrase(passphrase)
                                .build())
                        .build();
                ConnectivityManager.NetworkCallback callback =
                        new ConnectivityManager.NetworkCallback();
                cm.requestNetwork(request, callback);
                synchronized (lock) {
                    served.add(callback);
                }
            }
            session.sendMessage(peer, READY_ID, READY);
        } catch (Exception e) {
            Log.w(TAG, "serve", e);
        }
    }

    /** What the published service says once a data path can be asked for. */
    private static final byte[] READY = "ready".getBytes();
    private static final int READY_ID = 2;
    /** How long the joining side waits for "ready" after each "join". */
    private static final long READY_MS = 2_000;
    /** How many times it says "join" (a message can be lost) before it
     *  asks for the data path anyway: an app from before "ready" serves on
     *  "join" alone. */
    private static final int JOIN_TRIES = 4;

    /** Stops publishing, and the data paths it served. */
    public String stopAware() {
        ConnectivityManager cm =
                (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
        List<ConnectivityManager.NetworkCallback> callbacks;
        PublishDiscoverySession session;
        synchronized (lock) {
            callbacks = new ArrayList<>(served);
            served.clear();
            servedPeers.clear();
            session = publishing;
            publishing = null;
        }
        for (ConnectivityManager.NetworkCallback callback : callbacks) {
            try {
                cm.unregisterNetworkCallback(callback);
            } catch (Exception ignored) {
                // Already released.
            }
        }
        if (session != null) {
            session.close();
        }
        return "ok";
    }

    /**
     * Finds the Wi-Fi Aware service {@code service}, says so to it, and
     * opens a data path secured with {@code passphrase}. Returns {@code ok},
     * the network's handle (sockets are bound to it; {@link #leave} closes
     * it), the host's link-local IPv6 address and its interface's index.
     */
    public String joinAware(String service, String passphrase) {
        if (Build.VERSION.SDK_INT < 29) {
            return "error\nWi-Fi Aware needs Android 10 or later.";
        }
        SubscribeDiscoverySession subscription = null;
        try {
            if (!permitted()) {
                return "error\npermission";
            }
            final SubscribeDiscoverySession[] sub = {null};
            final PeerHandle[] peer = {null};
            final CountDownLatch ready = new CountDownLatch(1);
            // Twice, as hostAware: a dead session kept from before Wi-Fi
            // went off and on fails at once, and a fresh one is tried.
            for (int attempt = 0; attempt < 2 && peer[0] == null; attempt++) {
                if (attempt > 0) {
                    dropAware();
                }
                WifiAwareSession session = attach();
                if (session == null) {
                    return "error\nWi-Fi Aware is not available now.";
                }
                final boolean[] failed = {false};
                final CountDownLatch found = new CountDownLatch(1);
                SubscribeConfig config = new SubscribeConfig.Builder().setServiceName(service).build();
                session.subscribe(config, new DiscoverySessionCallback() {
                    @Override public void onMessageReceived(PeerHandle from, byte[] message) {
                        if (java.util.Arrays.equals(message, READY)) {
                            ready.countDown();
                        }
                    }

                    @Override public void onSubscribeStarted(SubscribeDiscoverySession started) {
                        sub[0] = started;
                    }

                    @Override public void onServiceDiscovered(
                            PeerHandle handle, byte[] info, List<byte[]> filter) {
                        peer[0] = handle;
                        found.countDown();
                    }

                    @Override public void onSessionConfigFailed() {
                        failed[0] = true;
                        found.countDown();
                    }
                }, main);
                found.await(20, TimeUnit.SECONDS);
                boolean started = sub[0] != null;
                if (peer[0] == null && started) {
                    sub[0].close();
                    sub[0] = null;
                }
                // Searched for its whole time on a live session: not found.
                if (peer[0] == null && started && !failed[0]) {
                    break;
                }
            }
            if (peer[0] == null || sub[0] == null) {
                if (sub[0] != null) {
                    sub[0].close();
                }
                return "error\nThe device's Wi-Fi Aware service was not found.";
            }
            subscription = sub[0];
            // "join", until the host says its side of the data path is
            // there; asked before it, Android turns the data path down.
            boolean answered = false;
            for (int i = 0; i < JOIN_TRIES && !answered; i++) {
                subscription.sendMessage(peer[0], 1 + i, "join".getBytes());
                answered = ready.await(READY_MS, TimeUnit.MILLISECONDS);
            }
            if (!answered) {
                Log.w(TAG, "no ready from " + service + "; asking for the data path anyway");
            }
            ConnectivityManager cm =
                    (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
            NetworkRequest request = new NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI_AWARE)
                    .setNetworkSpecifier(new WifiAwareNetworkSpecifier.Builder(subscription, peer[0])
                            .setPskPassphrase(passphrase)
                            .build())
                    .build();
            final Network[] network = {null};
            final Inet6Address[] address = {null};
            final String[] iface = {null};
            final CountDownLatch up = new CountDownLatch(1);
            ConnectivityManager.NetworkCallback callback = new ConnectivityManager.NetworkCallback() {
                private void check() {
                    if (network[0] != null && address[0] != null && iface[0] != null) {
                        up.countDown();
                    }
                }

                @Override public void onCapabilitiesChanged(Network n, NetworkCapabilities caps) {
                    TransportInfo info = caps.getTransportInfo();
                    if (info instanceof WifiAwareNetworkInfo) {
                        network[0] = n;
                        address[0] = ((WifiAwareNetworkInfo) info).getPeerIpv6Addr();
                        check();
                    }
                }

                @Override public void onLinkPropertiesChanged(Network n, LinkProperties props) {
                    iface[0] = props.getInterfaceName();
                    check();
                }

                @Override public void onUnavailable() {
                    up.countDown();
                }
            };
            cm.requestNetwork(request, callback, 30_000);
            if (!up.await(35, TimeUnit.SECONDS) || network[0] == null || address[0] == null
                    || iface[0] == null) {
                try {
                    cm.unregisterNetworkCallback(callback);
                } catch (Exception ignored) {
                    // Already released by the timeout.
                }
                subscription.close();
                return "error\nThe Wi-Fi Aware data path did not come up.";
            }
            NetworkInterface nic = NetworkInterface.getByName(iface[0]);
            int scope = nic != null ? nic.getIndex() : address[0].getScopeId();
            String handle = Long.toString(network[0].getNetworkHandle());
            synchronized (lock) {
                joined.put(handle, callback);
                subscriptions.put(handle, subscription);
            }
            Log.i(TAG, "joined " + service + " over Wi-Fi Aware on " + iface[0]);
            return "ok\n" + handle + "\n" + address[0].getHostAddress().split("%")[0] + "\n" + scope;
        } catch (SecurityException e) {
            if (subscription != null) {
                subscription.close();
            }
            return "error\npermission";
        } catch (Exception e) {
            if (subscription != null) {
                subscription.close();
            }
            Log.w(TAG, "joinAware", e);
            return "error\n" + e;
        }
    }

    /** Forgets the kept Wi-Fi Aware session (dead, or about to be). */
    private void dropAware() {
        WifiAwareSession old;
        synchronized (lock) {
            // A data path served or joined runs on it: closing it would
            // cut a transfer under way.
            if (publishing != null || !served.isEmpty() || !subscriptions.isEmpty()) {
                return;
            }
            old = aware;
            aware = null;
        }
        if (old != null) {
            try {
                old.close();
            } catch (Exception ignored) {
                // Already gone.
            }
        }
    }

    /** The Wi-Fi Aware session, attached once and kept. */
    private WifiAwareSession attach() throws InterruptedException {
        synchronized (lock) {
            if (aware != null) {
                return aware;
            }
        }
        WifiAwareManager manager =
                (WifiAwareManager) context.getSystemService(Context.WIFI_AWARE_SERVICE);
        if (manager == null || !manager.isAvailable()) {
            return null;
        }
        final WifiAwareSession[] got = {null};
        final CountDownLatch done = new CountDownLatch(1);
        manager.attach(new AttachCallback() {
            @Override public void onAttached(WifiAwareSession session) {
                got[0] = session;
                done.countDown();
            }

            @Override public void onAttachFailed() {
                done.countDown();
            }

            @Override public void onAwareSessionTerminated() {
                synchronized (lock) {
                    aware = null;
                }
            }
        }, main);
        done.await(10, TimeUnit.SECONDS);
        synchronized (lock) {
            aware = got[0];
            return aware;
        }
    }

    // ------------------------------------------------------------ helpers

    /** Hosting needs NEARBY_WIFI_DEVICES (13+) or fine location (before). */
    private boolean permitted() {
        String permission = Build.VERSION.SDK_INT >= 33
                ? "android.permission.NEARBY_WIFI_DEVICES"
                : Manifest.permission.ACCESS_FINE_LOCATION;
        return context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }

    private WifiP2pManager.Channel channel() {
        synchronized (lock) {
            if (channel == null) {
                channel = p2p.initialize(context, Looper.getMainLooper(), () -> {
                    synchronized (lock) {
                        channel = null;
                    }
                });
            }
            return channel;
        }
    }

    private interface Action {
        void run(WifiP2pManager.ActionListener listener);
    }

    private interface ChannelAction {
        void run(WifiP2pManager.Channel channel, WifiP2pManager.ActionListener listener);
    }

    private static final String BUSY = "Wi-Fi Direct is busy. Try again in a moment.";
    private static final int ATTEMPTS = 4;
    /** This phone answered "busy" while Wi-Fi Aware held the radio: its
     *  Wi-Fi runs one of the two at a time. */
    private static volatile boolean exclusive;

    /**
     * Runs a Wi-Fi Direct action once Android's Wi-Fi Direct is on. Android
     * answers "busy" to anything asked of it while it is off or coming up
     * (just after Wi-Fi came on, or on Android 13+ when a channel brings it
     * up), and while Wi-Fi Aware holds the radio on phones that cannot run
     * both. A busy answer gives the radio to Wi-Fi Direct (Aware stops until
     * the link is done), then makes a fresh channel, waiting longer each
     * time. Null when it was done, else why not.
     */
    private String whenReady(String what, ChannelAction action) throws InterruptedException {
        // A phone that said "busy" while Aware ran cannot run both: the
        // radio goes to Wi-Fi Direct before asking, not after a refusal.
        if (exclusive && AwareBridge.holdsRadio()) {
            AwareBridge.yieldWifi(true);
            dropAware();
        }
        for (int attempt = 0; attempt < ATTEMPTS; attempt++) {
            final WifiP2pManager.Channel ch = channel();
            // While Aware holds the radio of such a phone, Wi-Fi Direct
            // stays "not on": asked after 2 s, not 8, to hear "busy" sooner.
            boolean aware = AwareBridge.holdsRadio();
            boolean on = p2pEnabled(ch, attempt == 0 && aware ? 2_000 : 8_000);
            String failure = await(l -> action.run(ch, l), 15);
            if (!BUSY.equals(failure)) {
                return failure;
            }
            Log.w(TAG, what + ": busy (attempt " + (attempt + 1) + ", Wi-Fi Direct "
                    + (on ? "on" : "not on") + ")");
            if (attempt == ATTEMPTS - 1) {
                break;
            }
            if (aware) {
                exclusive = true;
                AwareBridge.yieldWifi(true);
                dropAware();
            } else {
                freshChannel();
            }
            Thread.sleep(1000L * (attempt + 1));
        }
        return "Wi-Fi Direct is in use by something else: a hotspot, screen casting, or another"
                + " app's Wi-Fi Direct. Turn it off and try again.";
    }

    /** Waits up to {@code ms} for Android's Wi-Fi Direct to be on. */
    private boolean p2pEnabled(WifiP2pManager.Channel ch, long ms) throws InterruptedException {
        long until = SystemClock.elapsedRealtime() + ms;
        while (true) {
            if (p2pState(ch) == WifiP2pManager.WIFI_P2P_STATE_ENABLED) {
                return true;
            }
            if (SystemClock.elapsedRealtime() > until) {
                return false;
            }
            Thread.sleep(250);
        }
    }

    /** Wi-Fi Direct's state: asked (Android 10+), else the last broadcast. */
    private int p2pState(WifiP2pManager.Channel ch) throws InterruptedException {
        if (Build.VERSION.SDK_INT >= 29) {
            final int[] state = {-1};
            final CountDownLatch done = new CountDownLatch(1);
            p2p.requestP2pState(ch, s -> {
                state[0] = s;
                done.countDown();
            });
            done.await(2, TimeUnit.SECONDS);
            return state[0];
        }
        Intent last = context.registerReceiver(null,
                new IntentFilter(WifiP2pManager.WIFI_P2P_STATE_CHANGED_ACTION));
        return last != null
                ? last.getIntExtra(WifiP2pManager.EXTRA_WIFI_STATE, -1)
                : WifiP2pManager.WIFI_P2P_STATE_ENABLED;
    }

    /** Drops the channel, so the next action makes a new one. */
    private void freshChannel() {
        synchronized (lock) {
            if (channel != null && Build.VERSION.SDK_INT >= 27) {
                try {
                    channel.close();
                } catch (RuntimeException ignored) {
                    // Already gone.
                }
            }
            channel = null;
        }
    }

    /** Runs one Wi-Fi Direct action; null when it succeeded, else why not. */
    private static String await(Action action, int seconds) throws InterruptedException {
        final String[] failure = {null};
        final CountDownLatch done = new CountDownLatch(1);
        action.run(new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() {
                done.countDown();
            }

            @Override public void onFailure(int reason) {
                failure[0] = reasonText(reason);
                done.countDown();
            }
        });
        if (!done.await(seconds, TimeUnit.SECONDS)) {
            return "Android did not answer.";
        }
        return failure[0];
    }

    private static String reasonText(int reason) {
        switch (reason) {
            case WifiP2pManager.P2P_UNSUPPORTED:
                return "This device has no Wi-Fi Direct.";
            case WifiP2pManager.BUSY:
                return BUSY;
            default:
                return "Wi-Fi Direct refused (" + reason + ").";
        }
    }

    private WifiP2pGroup groupInfo(WifiP2pManager.Channel ch) throws InterruptedException {
        final WifiP2pGroup[] out = {null};
        final CountDownLatch done = new CountDownLatch(1);
        p2p.requestGroupInfo(ch, group -> {
            out[0] = group;
            done.countDown();
        });
        done.await(3, TimeUnit.SECONDS);
        return out[0];
    }

    private WifiP2pInfo connectionInfo(WifiP2pManager.Channel ch) throws InterruptedException {
        final WifiP2pInfo[] out = {null};
        final CountDownLatch done = new CountDownLatch(1);
        p2p.requestConnectionInfo(ch, info -> {
            out[0] = info;
            done.countDown();
        });
        done.await(3, TimeUnit.SECONDS);
        return out[0];
    }
}
