package dev.dexdrop.nfc;

import android.app.Activity;
import android.app.Application;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.nfc.NfcAdapter;
import android.nfc.Tag;
import android.nfc.tech.IsoDep;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;
import java.io.IOException;
import java.lang.ref.WeakReference;
import java.lang.reflect.Method;
import java.util.HashMap;
import java.util.Map;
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
 * takes and returns text: {@code ok} and its fields, or {@code error} and
 * why, separated by newlines; states are {@code none} (no such hardware),
 * {@code off} (NFC switched off in the system's settings) or {@code ready}.
 *
 * <p>Reader mode belongs to an activity in front: this bridge follows the
 * activity in front from when it is made (the app makes it at start), and
 * turns reader mode on for whichever one is in front while a read waits.
 *
 * <p>Build with scripts/build-aar.sh nfc.
 */
public final class NfcBridge {
    private static final String TAG = "DexDropNfc";
    /** What {@link #cancel} puts where tags arrive. */
    private static final Object CANCELLED = new Object();
    /** Reader mode: ISO 14443 A and B (Android's card emulation is A), no NDEF check. */
    private static final int FLAGS = NfcAdapter.FLAG_READER_NFC_A
            | NfcAdapter.FLAG_READER_NFC_B
            | NfcAdapter.FLAG_READER_SKIP_NDEF_CHECK;

    private final Context context;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final BlockingQueue<Object> found = new LinkedBlockingQueue<>();
    /** The activity in front, or none. */
    private volatile WeakReference<Activity> front = new WeakReference<>(null);
    /** Whether a read waits for a tag. */
    private volatile boolean reading;
    /** The activity reader mode is on for. UI thread. */
    private Activity readingOn;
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

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public NfcBridge(Context context) {
        this.context = context.getApplicationContext();
        front = new WeakReference<>(nshFront(this.context));
        if (this.context instanceof Application) {
            ((Application) this.context).registerActivityLifecycleCallbacks(new Follower());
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

    private NfcAdapter adapter() {
        return NfcAdapter.getDefaultAdapter(context);
    }

    /** Whether this phone can read other phones. */
    public String readerState() {
        if (!context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_NFC)) {
            return "none";
        }
        NfcAdapter adapter = adapter();
        if (adapter == null) {
            return "none";
        }
        return adapter.isEnabled() ? "ready" : "off";
    }

    /** Whether other phones can read this one (host card emulation). */
    public String cardState() {
        if (!context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_NFC_HOST_CARD_EMULATION)) {
            return "none";
        }
        NfcAdapter adapter = adapter();
        if (adapter == null) {
            return "none";
        }
        return adapter.isEnabled() ? "ready" : "off";
    }

    /**
     * Shares {@code table} ({@code COMMAND=RESPONSE} lines in hexadecimal,
     * from {@code dexdrop_core::nfc::Card}), or nothing when it is empty.
     */
    public String share(String table) {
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
                return "error\nThe table is not hexadecimal.";
            }
            map.put(line.substring(0, eq).trim().toUpperCase(), response);
        }
        ApduService.share(map);
        return "ok";
    }

    /** Turns reader mode on for the activity in front, until {@link #stopReading}. */
    public String startReading() {
        NfcAdapter adapter = adapter();
        if (adapter == null) {
            return "error\nnone";
        }
        if (!adapter.isEnabled()) {
            return "error\noff";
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
    }

    /** Reader mode on for {@code activity}, if a read waits. UI thread. */
    private void follow(Activity activity) {
        if (!reading || activity == null || activity == readingOn) {
            return;
        }
        NfcAdapter adapter = adapter();
        if (adapter == null) {
            return;
        }
        try {
            adapter.enableReaderMode(activity, callback, FLAGS, new Bundle());
            readingOn = activity;
        } catch (RuntimeException e) {
            Log.w(TAG, "reader mode", e);
        }
    }

    /**
     * Waits up to {@code millis} for another phone and connects to it:
     * {@code ok}, {@code cancelled}, {@code timeout}, or {@code error} and why.
     */
    public String awaitTag(String millis) {
        Object next;
        try {
            next = found.poll(Long.parseLong(millis), TimeUnit.MILLISECONDS);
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
        IsoDep tag = IsoDep.get((Tag) next);
        if (tag == null) {
            return "error\nnot-iso";
        }
        try {
            tag.connect();
            tag.setTimeout(2000);
        } catch (IOException e) {
            return "error\n" + e;
        }
        close();
        connected = tag;
        return "ok";
    }

    /** Sends one command to the connected phone: {@code ok} and its response, in hexadecimal. */
    public String transceive(String apdu) {
        IsoDep tag = connected;
        byte[] command = unhex(apdu);
        if (tag == null || command == null) {
            return "error\nNo phone is connected.";
        }
        try {
            return "ok\n" + hex(tag.transceive(command));
        } catch (IOException | RuntimeException e) {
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
                Activity activity = readingOn;
                readingOn = null;
                NfcAdapter adapter = adapter();
                if (activity == null || adapter == null) {
                    return;
                }
                try {
                    adapter.disableReaderMode(activity);
                } catch (RuntimeException e) {
                    Log.w(TAG, "reader mode", e);
                }
            }
        });
        return "ok";
    }

    /** Ends the wait of {@link #awaitTag}: it answers {@code cancelled}. */
    public String cancel() {
        found.offer(CANCELLED);
        return "ok";
    }

    /** Opens the system's NFC settings, where the user switches it on. */
    public String openSettings() {
        try {
            context.startActivity(new Intent(Settings.ACTION_NFC_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (RuntimeException e) {
            context.startActivity(new Intent(Settings.ACTION_WIRELESS_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        }
        return "ok";
    }

    private void close() {
        IsoDep tag = connected;
        connected = null;
        if (tag != null) {
            try {
                tag.close();
            } catch (IOException ignored) {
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
        if (text.length() % 2 != 0) {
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

    /** Follows the activity in front; a read waiting moves reader mode to it. */
    private final class Follower implements Application.ActivityLifecycleCallbacks {
        @Override
        public void onActivityResumed(Activity activity) {
            front = new WeakReference<>(activity);
            follow(activity);
        }

        @Override
        public void onActivityDestroyed(Activity activity) {
            if (front.get() == activity) {
                front = new WeakReference<>(null);
            }
            if (readingOn == activity) {
                readingOn = null;
            }
        }

        @Override
        public void onActivityCreated(Activity activity, Bundle state) {}

        @Override
        public void onActivityStarted(Activity activity) {}

        @Override
        public void onActivityPaused(Activity activity) {}

        @Override
        public void onActivityStopped(Activity activity) {}

        @Override
        public void onActivitySaveInstanceState(Activity activity, Bundle state) {}
    }
}
