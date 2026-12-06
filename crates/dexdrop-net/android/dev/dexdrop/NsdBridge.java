package dev.dexdrop;

import android.content.Context;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Build;
import android.os.SystemClock;
import android.util.Log;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * DexDrop's bridge to Android's DNS-SD service ({@link NsdManager}).
 *
 * <p>Made by the Rust discovery adapter
 * (crates/dexdrop-net/src/discovery/nsd.rs), which calls these methods from
 * one thread and reads what was found with {@link #poll}. The system does
 * the multicast work, so the app needs no multicast lock or extra
 * permission.
 *
 * <p>Events, one per {@link #poll}, fields separated by U+0001:
 * <ul>
 *   <li>{@code F name addresses port txt}: a service resolved; {@code addresses}
 *       are comma-separated, {@code txt} is
 *       {@code key=value} entries separated by U+0002;
 *   <li>{@code L name}: a service went away;
 *   <li>{@code E message}: discovery failed.
 * </ul>
 *
 * <p>Build with scripts/build-nsd-dex.sh.
 */
public final class NsdBridge {
    private static final char SEP = '\u0001';
    private static final char TXT_SEP = '\u0002';
    private static final String TAG = "DexDropNsd";

    private final NsdManager nsd;
    private final LinkedBlockingQueue<String> events = new LinkedBlockingQueue<>();
    private final ArrayDeque<NsdServiceInfo> toResolve = new ArrayDeque<>();
    private boolean resolving;
    private NsdManager.DiscoveryListener browser;
    private NsdManager.RegistrationListener registration;
    /** Services found, by name: their TXT records change (a code shown,
     *  a new name), which Android's browsing does not report again. */
    private final Map<String, NsdServiceInfo> known = new HashMap<>();
    /** Android 14+: each service's updates, followed once resolved. */
    private final Map<String, Object> following = new HashMap<>();
    /** Before Android 14: when the services were last resolved again. */
    private long refreshedAt = SystemClock.elapsedRealtime();
    private static final long REFRESH_MS = 30_000;

    /** What this device advertises, kept to register it again. */
    private NsdServiceInfo advertised;
    /** Whether the system said the current registration is published. */
    private boolean confirmed;
    private long registeredAt;
    /** When a withdrawn, unconfirmed advertisement is registered again. */
    private long retryAt;
    /** How long a registration may stay unconfirmed: doubles per retry. */
    private long confirmWithin;
    /** Android's mDNS answers in about a second (probing); after its
     *  sockets restart (every client gone and back, as when the app is
     *  relaunched), a replacement can be accepted and never published,
     *  leaving this device on no network. */
    private static final long CONFIRM_MS = 4_000;
    private static final long CONFIRM_MAX_MS = 60_000;
    /** The pause between withdrawing a stuck registration and the next. */
    private static final long RETRY_GAP_MS = 1_500;

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public NsdBridge(Context context) {
        nsd = (NsdManager) context.getSystemService(Context.NSD_SERVICE);
        if (nsd == null) {
            throw new IllegalStateException("no network service discovery");
        }
    }

    /** Starts browsing for {@code type}, e.g. {@code _dexdrop._tcp}. */
    public synchronized void browse(String type) {
        if (browser != null) {
            return;
        }
        browser = new NsdManager.DiscoveryListener() {
            @Override public void onDiscoveryStarted(String serviceType) {
                Log.i(TAG, "browsing for " + serviceType);
            }
            @Override public void onDiscoveryStopped(String serviceType) {}

            @Override public void onStartDiscoveryFailed(String serviceType, int errorCode) {
                Log.w(TAG, "discovery failed: " + errorCode);
                events.add("E" + SEP + "Discovery could not start (" + errorCode + ").");
            }

            @Override public void onStopDiscoveryFailed(String serviceType, int errorCode) {}

            @Override public void onServiceFound(NsdServiceInfo info) {
                synchronized (NsdBridge.this) {
                    known.put(info.getServiceName(), info);
                }
                resolve(info);
            }

            @Override public void onServiceLost(NsdServiceInfo info) {
                unfollow(info.getServiceName());
                events.add("L" + SEP + info.getServiceName());
            }
        };
        nsd.discoverServices(type, NsdManager.PROTOCOL_DNS_SD, browser);
    }

    /** Advertises this device, replacing an earlier advertisement. */
    public synchronized void advertise(String name, String type, int port, String txt) {
        withdraw();
        advertised = describe(name, type, port, txt);
        confirmWithin = CONFIRM_MS;
        register(advertised);
    }

    private static NsdServiceInfo describe(String name, String type, int port, String txt) {
        NsdServiceInfo info = new NsdServiceInfo();
        info.setServiceName(name);
        info.setServiceType(type);
        info.setPort(port);
        if (!txt.isEmpty()) {
            for (String entry : txt.split(String.valueOf(TXT_SEP))) {
                int eq = entry.indexOf('=');
                if (eq > 0) {
                    info.setAttribute(entry.substring(0, eq), entry.substring(eq + 1));
                }
            }
        }
        return info;
    }

    private void register(NsdServiceInfo info) {
        registeredAt = SystemClock.elapsedRealtime();
        confirmed = false;
        registration = new NsdManager.RegistrationListener() {
            @Override public void onServiceRegistered(NsdServiceInfo registered) {
                Log.i(TAG, "advertised as " + registered.getServiceName());
                synchronized (NsdBridge.this) {
                    if (registration == this) {
                        confirmed = true;
                    }
                }
            }
            @Override public void onServiceUnregistered(NsdServiceInfo unregistered) {}

            @Override public void onRegistrationFailed(NsdServiceInfo failed, int errorCode) {
                Log.w(TAG, "registration failed: " + errorCode);
                events.add("E" + SEP + "This device could not be advertised (" + errorCode + ").");
            }

            @Override public void onUnregistrationFailed(NsdServiceInfo failed, int errorCode) {}
        };
        nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, registration);
    }

    /** Stops advertising; browsing continues. */
    public synchronized void withdraw() {
        advertised = null;
        retryAt = 0;
        unregister();
    }

    private void unregister() {
        if (registration != null) {
            try {
                nsd.unregisterService(registration);
            } catch (IllegalArgumentException ignored) {
                // Never registered (registration failed).
            }
            registration = null;
        }
    }

    /** Stops browsing and advertising. */
    public synchronized void stop() {
        withdraw();
        for (String name : new java.util.ArrayList<>(known.keySet())) {
            unfollow(name);
        }
        if (browser != null) {
            try {
                nsd.stopServiceDiscovery(browser);
            } catch (IllegalArgumentException ignored) {
                // Discovery never started.
            }
            browser = null;
        }
    }

    /** The next event, or null after {@code timeoutMs} without one. */
    public String poll(int timeoutMs) throws InterruptedException {
        refresh();
        reassert();
        return events.poll(timeoutMs, TimeUnit.MILLISECONDS);
    }

    /** Registers the advertisement again when the system has not
     *  published it in time: withdrawn first, then registered after a
     *  pause, with a longer wait each time. */
    private synchronized void reassert() {
        if (advertised == null) {
            return;
        }
        long now = SystemClock.elapsedRealtime();
        if (retryAt != 0) {
            if (now >= retryAt) {
                retryAt = 0;
                register(advertised);
            }
            return;
        }
        if (registration == null || confirmed || now - registeredAt < confirmWithin) {
            return;
        }
        Log.w(TAG, "not advertised after " + confirmWithin + " ms; registering again");
        unregister();
        confirmWithin = Math.min(confirmWithin * 2, CONFIRM_MAX_MS);
        retryAt = now + RETRY_GAP_MS;
    }

    /** Before Android 14: every service found is resolved again every
     *  30 s, so a changed TXT record (a code shown or closed, a new name)
     *  is seen; Android 14 says so itself ({@link #follow}). */
    private synchronized void refresh() {
        if (Build.VERSION.SDK_INT >= 34) {
            return;
        }
        long now = SystemClock.elapsedRealtime();
        if (now - refreshedAt < REFRESH_MS) {
            return;
        }
        refreshedAt = now;
        for (NsdServiceInfo info : known.values()) {
            if (!toResolve.contains(info)) {
                toResolve.add(info);
            }
        }
        resolveNext();
    }

    /** Android 14+: follows a resolved service's updates (its TXT record
     *  and addresses), each said as a new resolution. */
    private synchronized void follow(NsdServiceInfo info) {
        if (Build.VERSION.SDK_INT < 34 || following.containsKey(info.getServiceName())) {
            return;
        }
        try {
            NsdManager.ServiceInfoCallback callback = new NsdManager.ServiceInfoCallback() {
                @Override public void onServiceInfoCallbackRegistrationFailed(int errorCode) {
                    synchronized (NsdBridge.this) {
                        following.remove(info.getServiceName());
                    }
                }

                @Override public void onServiceUpdated(NsdServiceInfo updated) {
                    found(updated);
                }

                @Override public void onServiceLost() {}

                @Override public void onServiceInfoCallbackUnregistered() {}
            };
            nsd.registerServiceInfoCallback(info, Runnable::run, callback);
            following.put(info.getServiceName(), callback);
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot follow " + info.getServiceName() + ": " + e);
        }
    }

    private synchronized void unfollow(String name) {
        known.remove(name);
        Object callback = following.remove(name);
        if (callback != null && Build.VERSION.SDK_INT >= 34) {
            try {
                nsd.unregisterServiceInfoCallback((NsdManager.ServiceInfoCallback) callback);
            } catch (RuntimeException ignored) {
                // Already gone.
            }
        }
    }

    // Before Android 14 the system resolves one service at a time: queue.
    private synchronized void resolve(NsdServiceInfo info) {
        toResolve.add(info);
        resolveNext();
    }

    private synchronized void resolveNext() {
        if (resolving || toResolve.isEmpty()) {
            return;
        }
        resolving = true;
        final NsdServiceInfo info = toResolve.poll();
        resolveWithRetries(info, 3);
    }

    @SuppressWarnings("deprecation")
    private void resolveWithRetries(final NsdServiceInfo info, final int attempts) {
        nsd.resolveService(info, new NsdManager.ResolveListener() {
            @Override public void onResolveFailed(NsdServiceInfo failed, int errorCode) {
                if (attempts > 1) {
                    resolveWithRetries(info, attempts - 1);
                } else {
                    done();
                }
            }

            @Override public void onServiceResolved(NsdServiceInfo resolved) {
                found(resolved);
                follow(info);
                done();
            }
        });
    }

    /** Says a resolved service: its name, addresses, port and TXT record. */
    @SuppressWarnings("deprecation")
    private void found(NsdServiceInfo resolved) {
        InetAddress host = resolved.getHost();
        if (host == null) {
            return;
        }
        StringBuilder txt = new StringBuilder();
        for (Map.Entry<String, byte[]> e : resolved.getAttributes().entrySet()) {
            if (txt.length() > 0) {
                txt.append(TXT_SEP);
            }
            txt.append(e.getKey()).append('=');
            if (e.getValue() != null) {
                txt.append(new String(e.getValue(), StandardCharsets.UTF_8));
            }
        }
        String addresses = addresses(resolved, host);
        Log.i(TAG, "resolved " + resolved.getServiceName() + " at " + addresses);
        events.add("F" + SEP + resolved.getServiceName() + SEP + addresses + SEP
                + resolved.getPort() + SEP + txt);
    }

    /**
     * Every address of a resolved service, comma-separated, without IPv6
     * scope suffixes: Android 14 reports them all ({@code getHostAddresses}),
     * earlier versions one ({@code getHost}).
     */
    private static String addresses(NsdServiceInfo resolved, InetAddress host) {
        StringBuilder out = new StringBuilder();
        try {
            Object all = NsdServiceInfo.class.getMethod("getHostAddresses").invoke(resolved);
            if (all instanceof java.util.List) {
                for (Object a : (java.util.List<?>) all) {
                    if (a instanceof InetAddress) {
                        append(out, (InetAddress) a);
                    }
                }
            }
        } catch (ReflectiveOperationException ignored) {
            // Before Android 14.
        }
        if (out.length() == 0) {
            append(out, host);
        }
        return out.toString();
    }

    private static void append(StringBuilder out, InetAddress address) {
        String text = address.getHostAddress();
        int scope = text.indexOf('%');
        if (out.length() > 0) {
            out.append(',');
        }
        out.append(scope >= 0 ? text.substring(0, scope) : text);
    }

    private synchronized void done() {
        resolving = false;
        resolveNext();
    }
}
