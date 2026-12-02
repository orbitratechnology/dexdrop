package dev.dexdrop.nfc;

import android.app.Activity;
import android.app.Application;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.nfc.NfcAdapter;
import android.nfc.Tag;
import android.nfc.cardemulation.CardEmulation;
import android.nfc.tech.IsoDep;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;
import java.lang.ref.WeakReference;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.Map;
import java.util.Set;
import java.util.WeakHashMap;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * DexDrop's NFC on Android (docs/NFC.md): sharing an invitation as a card
 * ({@link ApduService}, host card emulation) and reading another phone's in
 * reader mode.
 *
 * <p>Made by the Rust side (crates/dexdrop-nfc/src/android.rs), which calls
 * these methods from its own threads; the waiting ones block. Every method
 * takes and returns text: {@code ok} and its fields, or {@code error} and a
 * word saying why ({@code none}: no such hardware, {@code off}: NFC switched
 * off, {@code no-activity}: DexDrop not in front, {@code failed}: anything
 * else, logged here); states are {@code none}, {@code off} or {@code ready}.
 * No method throws: what goes wrong is logged under {@value #TAG} and
 * answered in a word, so no exception crosses into Rust or reaches a page.
 *
 * <p>The lifecycle (docs/NFC.md, "Android's lifecycle"):
 * <ul>
 *   <li>Reader mode belongs to an activity in front. This bridge follows
 *   the activity in front from when it is made (the app makes it at start)
 *   and turns reader mode on for whichever one is resumed while a read
 *   waits; ending the read turns it off for every activity it was turned on
 *   for, so no activity keeps reader mode (which turns this phone's card
 *   off) after its read.
 *   <li>While an activity of the app is resumed, DexDrop's card is the
 *   preferred service ({@link CardEmulation#setPreferredService}), as
 *   Android recommends for apps the user expects to be read; it is unset
 *   when the activity pauses.
 *   <li>NFC switched on or off ({@link NfcAdapter#ACTION_ADAPTER_STATE_CHANGED})
 *   ends a read waiting with {@code off} and wakes
 *   {@link #awaitStateChange}, so the app updates while it stays in front
 *   (quick settings).
 * </ul>
 *
 * <p>Build with scripts/build-aar.sh nfc.
 */
public final class NfcBridge {
    private static final String TAG = "DexDropNfc";
    /** What {@link #cancel} puts where tags arrive. */
    private static final Object CANCELLED = new Object();
    /** What NFC switched off puts where tags arrive. */
    private static final Object OFF = new Object();
    /** Reader mode: ISO 14443 A and B (Android's card emulation is A), no NDEF check. */
    private static final int FLAGS = NfcAdapter.FLAG_READER_NFC_A
            | NfcAdapter.FLAG_READER_NFC_B
            | NfcAdapter.FLAG_READER_SKIP_NDEF_CHECK;
    /** How long one command to the other phone may take. */
    private static final int TRANSCEIVE_TIMEOUT_MS = 2000;

    private final Context context;
    private final ComponentName card;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final BlockingQueue<Object> found = new LinkedBlockingQueue<>();
    /** NFC switched on or off since {@link #awaitStateChange} last answered. */
    private final BlockingQueue<Object> changes = new LinkedBlockingQueue<>(1);
    /** The activity in front, or none. */
    private volatile WeakReference<Activity> front = new WeakReference<>(null);
    /** Whether a read waits for a tag. */
    private volatile boolean reading;
    /** The activities reader mode is on for. UI thread. */
    private final Set<Activity> readingOn = Collections.newSetFromMap(new WeakHashMap<Activity, Boolean>());
    /** The tag being read. */
    private volatile IsoDep connected;

    private final NfcAdapter.ReaderCallback callback = new NfcAdapter.ReaderCallback() {
        @Override
        public void onTagDiscovered(Tag tag) {
            if (reading) {
                found.offer(tag);
            }
        }
    };

    private final BroadcastReceiver adapterState = new BroadcastReceiver() {
        @Override
        public void onReceive(Context c, Intent intent) {
            int state = intent.getIntExtra(NfcAdapter.EXTRA_ADAPTER_STATE, NfcAdapter.STATE_OFF);
            if (state == NfcAdapter.STATE_TURNING_OFF || state == NfcAdapter.STATE_OFF) {
                if (reading) {
                    found.offer(OFF);
                }
            }
            if (state == NfcAdapter.STATE_ON || state == NfcAdapter.STATE_OFF) {
                changes.offer(Boolean.TRUE);
            }
            if (state == NfcAdapter.STATE_ON) {
                // NFC came back while the app is in front: be the preferred
                // card again.
                Activity activity = front.get();
                if (activity != null) {
                    prefer(activity, true);
                }
            }
        }
    };

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public NfcBridge(Context context) {
        this.context = context.getApplicationContext() != null ? context.getApplicationContext() : context;
        this.card = new ComponentName(this.context, ApduService.class);
        front = new WeakReference<>(nshFront(this.context));
        if (this.context instanceof Application) {
            ((Application) this.context).registerActivityLifecycleCallbacks(new Follower());
        }
        try {
            IntentFilter filter = new IntentFilter(NfcAdapter.ACTION_ADAPTER_STATE_CHANGED);
            if (Build.VERSION.SDK_INT >= 33) {
                // A protected system broadcast: delivered to a receiver
                // that is not exported.
                this.context.registerReceiver(adapterState, filter, Context.RECEIVER_NOT_EXPORTED);
            } else {
                this.context.registerReceiver(adapterState, filter);
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "NFC state changes", e);
        }
    }

    /**
     * The activity in front as NSH follows it (its runtime's
     * {@code Permissions.front()}), for a bridge made after it came to front.
     * {@code null} when NSH has no such method.
     */
    private static Activity nshFront(Context context) {
        try {
            Class<?> permissions = Class.forName("com.longbridge.nsh.Permissions", false, context.getClassLoader());
            Method method = permissions.getDeclaredMethod("front");
            method.setAccessible(true);
            Object activity = method.invoke(null);
            return activity instanceof Activity ? (Activity) activity : null;
        } catch (Throwable e) {
            return null;
        }
    }

    /** The adapter, or {@code null} without NFC (or with its service gone). */
    private NfcAdapter adapter() {
        try {
            return NfcAdapter.getDefaultAdapter(context);
        } catch (RuntimeException e) {
            Log.w(TAG, "adapter", e);
            return null;
        }
    }

    private boolean has(String feature) {
        try {
            return context.getPackageManager().hasSystemFeature(feature);
        } catch (RuntimeException e) {
            return false;
        }
    }

    /** {@code ready}, {@code off} or {@code none} for {@code adapter}. */
    private static String enabled(NfcAdapter adapter) {
        if (adapter == null) {
            return "none";
        }
        try {
            return adapter.isEnabled() ? "ready" : "off";
        } catch (RuntimeException e) {
            Log.w(TAG, "state", e);
            return "none";
        }
    }

    /** Whether this phone can read other phones. */
    public String readerState() {
        try {
            if (!has(PackageManager.FEATURE_NFC)) {
                return "none";
            }
            NfcAdapter adapter = adapter();
            String state = enabled(adapter);
            // Android 15 lets the user switch reading off on its own
            // (the "reader option"), leaving the card on.
            if ("ready".equals(state) && Build.VERSION.SDK_INT >= 35) {
                try {
                    if (adapter.isReaderOptionSupported() && !adapter.isReaderOptionEnabled()) {
                        return "off";
                    }
                } catch (RuntimeException ignored) {
                    // Not on this phone: reading follows NFC.
                }
            }
            return state;
        } catch (Throwable e) {
            Log.w(TAG, "reader state", e);
            return "none";
        }
    }

    /** Whether other phones can read this one (host card emulation). */
    public String cardState() {
        try {
            if (!has(PackageManager.FEATURE_NFC_HOST_CARD_EMULATION)) {
                return "none";
            }
            return enabled(adapter());
        } catch (Throwable e) {
            Log.w(TAG, "card state", e);
            return "none";
        }
    }

    /**
     * Shares {@code table} ({@code COMMAND=RESPONSE} lines in hexadecimal,
     * from {@code dexdrop_core::nfc::Card}), or nothing when it is empty.
     */
    public String share(String table) {
        try {
            if (table == null || table.trim().isEmpty()) {
                ApduService.share(null);
                return "ok";
            }
            Map<String, byte[]> map = new HashMap<>();
            for (String line : table.split("\n")) {
                int eq = line.indexOf('=');
                if (eq <= 0) {
                    continue;
                }
                byte[] response = unhex(line.substring(eq + 1).trim());
                if (response == null) {
                    ApduService.share(null);
                    return "error\nfailed";
                }
                map.put(line.substring(0, eq).trim().toUpperCase(java.util.Locale.ROOT), response);
            }
            ApduService.share(Collections.unmodifiableMap(map));
            return "ok";
        } catch (Throwable e) {
            Log.w(TAG, "share", e);
            ApduService.share(null);
            return "error\nfailed";
        }
    }

    /** Turns reader mode on for the activity in front, until {@link #stopReading}. */
    public String startReading() {
        try {
            if (!has(PackageManager.FEATURE_NFC)) {
                return "error\nnone";
            }
            String state = readerState();
            if (!"ready".equals(state)) {
                return "error\n" + state;
            }
            if (front.get() == null) {
                return "error\nno-activity";
            }
            found.clear();
            reading = true;
            main.post(new Runnable() {
                @Override
                public void run() {
                    follow(front.get());
                }
            });
            return "ok";
        } catch (Throwable e) {
            Log.w(TAG, "start reading", e);
            reading = false;
            return "error\nfailed";
        }
    }

    /** Reader mode on for {@code activity}, if a read waits. UI thread. */
    private void follow(Activity activity) {
        if (!reading || activity == null || readingOn.contains(activity)
                || activity.isFinishing()) {
            return;
        }
        NfcAdapter adapter = adapter();
        if (adapter == null) {
            return;
        }
        try {
            adapter.enableReaderMode(activity, callback, FLAGS, null);
            readingOn.add(activity);
        } catch (RuntimeException e) {
            Log.w(TAG, "reader mode on", e);
        }
    }

    /**
     * Waits up to {@code millis} for another phone and connects to it:
     * {@code ok}, {@code cancelled}, {@code off}, {@code timeout}, or
     * {@code error} and why (a tag that is not a phone, one gone already).
     */
    public String awaitTag(String millis) {
        try {
            Object next;
            try {
                next = found.poll(Long.parseLong(millis.trim()), TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return "cancelled";
            }
            if (next == null) {
                return "timeout";
            }
            if (next == CANCELLED) {
                return "cancelled";
            }
            if (next == OFF) {
                return "off";
            }
            IsoDep tag = IsoDep.get((Tag) next);
            if (tag == null) {
                return "error\nnot an ISO-DEP tag";
            }
            close();
            try {
                tag.connect();
                tag.setTimeout(TRANSCEIVE_TIMEOUT_MS);
            } catch (Exception e) {
                closeQuietly(tag);
                return "error\n" + e;
            }
            connected = tag;
            return "ok";
        } catch (Throwable e) {
            Log.w(TAG, "await tag", e);
            return "error\n" + e;
        }
    }

    /** Sends one command to the connected phone: {@code ok} and its response, in hexadecimal. */
    public String transceive(String apdu) {
        IsoDep tag = connected;
        byte[] command = apdu == null ? null : unhex(apdu);
        if (tag == null || command == null) {
            return "error\nNo phone is connected.";
        }
        try {
            byte[] response = tag.transceive(command);
            if (response == null) {
                return "error\nNo response.";
            }
            return "ok\n" + hex(response);
        } catch (Throwable e) {
            // TagLostException (moved apart), IOException, SecurityException
            // (the tag left the field): the Rust side waits for the next tap.
            return "error\n" + e;
        }
    }

    /** Ends a read: the connection closes and reader mode goes off. */
    public String stopReading() {
        reading = false;
        close();
        found.clear();
        main.post(new Runnable() {
            @Override
            public void run() {
                if (reading) {
                    // A new read started meanwhile: it keeps reader mode.
                    return;
                }
                NfcAdapter adapter = adapter();
                for (Activity activity : new ArrayList<>(readingOn)) {
                    if (adapter == null) {
                        break;
                    }
                    try {
                        adapter.disableReaderMode(activity);
                    } catch (RuntimeException e) {
                        Log.w(TAG, "reader mode off", e);
                    }
                }
                readingOn.clear();
            }
        });
        return "ok";
    }

    /** Ends the wait of {@link #awaitTag}: it answers {@code cancelled}. */
    public String cancel() {
        found.offer(CANCELLED);
        return "ok";
    }

    /**
     * Waits up to {@code millis} for NFC to be switched on or off:
     * {@code changed} or {@code timeout}.
     */
    public String awaitStateChange(String millis) {
        try {
            Object change = changes.poll(Long.parseLong(millis.trim()), TimeUnit.MILLISECONDS);
            return change != null ? "changed" : "timeout";
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return "timeout";
        } catch (Throwable e) {
            Log.w(TAG, "state change", e);
            return "timeout";
        }
    }

    /**
     * Opens the system's NFC settings, where the user switches it on: from
     * the activity in front (Back returns to DexDrop), else as a task of its
     * own. The general wireless settings, then Settings, where a phone has
     * no NFC page. {@code error} when none opens.
     */
    public String openSettings() {
        String[] actions = {
            Settings.ACTION_NFC_SETTINGS,
            Settings.ACTION_WIRELESS_SETTINGS,
            Settings.ACTION_SETTINGS,
        };
        Activity activity = front.get();
        for (String action : actions) {
            Intent intent = new Intent(action);
            try {
                if (activity != null && !activity.isFinishing()) {
                    activity.startActivity(intent);
                } else {
                    context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
                }
                return "ok";
            } catch (ActivityNotFoundException e) {
                // The next, more general page.
            } catch (Throwable e) {
                Log.w(TAG, "settings", e);
            }
        }
        return "error\nno-settings";
    }

    /** DexDrop's card preferred (or not) while {@code activity} is in front. UI thread. */
    private void prefer(Activity activity, boolean on) {
        if (!has(PackageManager.FEATURE_NFC_HOST_CARD_EMULATION)) {
            return;
        }
        NfcAdapter adapter = adapter();
        if (adapter == null) {
            return;
        }
        try {
            CardEmulation emulation = CardEmulation.getInstance(adapter);
            if (on) {
                emulation.setPreferredService(activity, card);
            } else {
                emulation.unsetPreferredService(activity);
            }
        } catch (Throwable e) {
            // Not resumed any more, NFC off, or the service gone: Android
            // still routes DexDrop's application ID to its only card.
            Log.i(TAG, "preferred card: " + e);
        }
    }

    private void close() {
        IsoDep tag = connected;
        connected = null;
        closeQuietly(tag);
    }

    private static void closeQuietly(IsoDep tag) {
        if (tag != null) {
            try {
                tag.close();
            } catch (Throwable ignored) {
                // Gone already.
            }
        }
    }

    /** Uppercase hexadecimal. */
    static String hex(byte[] bytes) {
        char[] digits = "0123456789ABCDEF".toCharArray();
        StringBuilder out = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) {
            out.append(digits[(b >> 4) & 0xF]).append(digits[b & 0xF]);
        }
        return out.toString();
    }

    /** The bytes of {@code text}'s hexadecimal, or {@code null}. */
    static byte[] unhex(String text) {
        if (text == null || text.length() % 2 != 0) {
            return null;
        }
        byte[] out = new byte[text.length() / 2];
        for (int i = 0; i < out.length; i++) {
            int hi = Character.digit(text.charAt(2 * i), 16);
            int lo = Character.digit(text.charAt(2 * i + 1), 16);
            if (hi < 0 || lo < 0) {
                return null;
            }
            out[i] = (byte) ((hi << 4) | lo);
        }
        return out;
    }

    /**
     * Follows the activity in front: a read waiting moves reader mode to
     * it, and DexDrop's card is preferred while it is resumed.
     */
    private final class Follower implements Application.ActivityLifecycleCallbacks {
        @Override
        public void onActivityResumed(final Activity activity) {
            front = new WeakReference<>(activity);
            // After onResume has returned: CardEmulation and reader mode
            // want an activity that is resumed.
            main.post(new Runnable() {
                @Override
                public void run() {
                    if (front.get() != activity) {
                        return;
                    }
                    prefer(activity, true);
                    follow(activity);
                }
            });
        }

        @Override
        public void onActivityPaused(Activity activity) {
            // Still resumed during onPause, as unsetPreferredService wants.
            prefer(activity, false);
        }

        @Override
        public void onActivityDestroyed(Activity activity) {
            if (front.get() == activity) {
                front = new WeakReference<>(null);
            }
            readingOn.remove(activity);
        }

        @Override
        public void onActivityCreated(Activity activity, Bundle state) {}

        @Override
        public void onActivityStarted(Activity activity) {}

        @Override
        public void onActivityStopped(Activity activity) {}

        @Override
        public void onActivitySaveInstanceState(Activity activity, Bundle state) {}
    }
}
