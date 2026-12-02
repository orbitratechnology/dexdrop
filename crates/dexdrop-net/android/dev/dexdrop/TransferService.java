package dev.dexdrop;

import android.app.ActivityManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * What DexDrop shows outside the app (docs/BACKGROUND.md, ADR-017), driven
 * by the Rust side's background driver
 * (crates/dexdrop-net/src/android_service.rs) whether or not the app's
 * screen is open:
 *
 * <ul>
 *   <li>A foreground service with an ongoing notification: the transfers'
 *       progress with Pause or Resume and Stop, or "Ready to receive" with
 *       Turn off while DexDrop stays reachable when closed. Of type
 *       {@code connectedDevice} (nearby devices reach it) and, while files
 *       move, {@code dataSync} too, holding Wi-Fi locks.
 *   <li>A request's notification with Accept and Decline, and one when a
 *       transfer ends: both only while the app is not in front, where its
 *       own screen says so.
 *   <li>The buttons pressed, from {@link TransferActions}, queued for
 *       {@link #nextAction}.
 * </ul>
 *
 * <p>Android only lets an app start a foreground service while it is in
 * front (Android 12+): the engine starts with the app, and with DexDrop
 * staying reachable the service runs from then on. dexdrop-net's Cargo.toml
 * declares the service, the receiver and their permissions.
 *
 * <p>While files move it also holds Wi-Fi locks, so the radio does not doze
 * between packets: {@code WIFI_MODE_FULL_LOW_LATENCY} (Android 10+) and,
 * before Android 14, {@code WIFI_MODE_FULL_HIGH_PERF}; released when
 * nothing moves.
 *
 * <p>Build with scripts/build-nsd-dex.sh.
 */
public final class TransferService extends Service {
    private static final String TAG = "DexDropTransfers";
    private static final String CHANNEL = "dexdrop-transfers";
    private static final String REQUESTS = "dexdrop-requests";
    private static final String DONE = "dexdrop-done";
    private static final int ID = 0xDD01;
    private static final int REQUEST_ID = 0xDD02;
    private static final int DONE_ID = 0xDD03;
    /** The buttons pressed, as {@code action\nargument}. */
    static final BlockingQueue<String> ACTIONS = new LinkedBlockingQueue<>();

    private static final int IDLE = 0;
    /** Asked to start; Android has not called onStartCommand yet. */
    private static final int STARTING = 1;
    private static final int RUNNING = 2;

    /**
     * Guards the fields below: show and hide come from Rust threads, the
     * system's calls on the main thread.
     */
    private static final Object LOCK = new Object();
    private static int state = IDLE;
    /**
     * hide came while starting. Android kills an app that stops a service
     * started with startForegroundService before it calls startForeground
     * (ForegroundServiceDidNotStartInTimeException), as a transfer that ends
     * within moments would: onStartCommand goes into the foreground, then
     * stops.
     */
    private static boolean stopWhenStarted;
    private static String lastTitle = "DexDrop";
    private static String lastText = "";
    private static int lastPercent = -1;
    private static boolean lastUpload;
    private static boolean lastMoving;
    private static String lastActions = "";
    /** The running service, to change its type as files start or stop moving. */
    private static TransferService running;
    private static boolean runningMoving;
    /** The Wi-Fi locks held while files move (none when not allowed). */
    private static WifiManager.WifiLock lowLatency;
    private static WifiManager.WifiLock highPerf;

    /**
     * Shows {@code title} and {@code text} with {@code percent} done (-1:
     * not known; {@code upload}: something is being sent; {@code moving}:
     * files move, a data transfer too) and {@code actions}
     * ({@code name=label} lines), starting the service when it does not run.
     * Returns {@code ok}, or why it could not start (the app is in the
     * background).
     */
    public static String show(
            Context context,
            String title,
            String text,
            int percent,
            boolean upload,
            boolean moving,
            String actions) {
        synchronized (LOCK) {
            lastTitle = title;
            lastText = text;
            lastPercent = percent;
            lastUpload = upload;
            lastMoving = moving;
            lastActions = actions;
            stopWhenStarted = false;
            if (moving) {
                holdWifi(context);
            } else {
                releaseWifi();
            }
            try {
                if (state == RUNNING) {
                    Notification n = build(context);
                    TransferService service = running;
                    if (service != null && runningMoving != moving) {
                        service.foreground(n, moving);
                    } else {
                        manager(context).notify(ID, n);
                    }
                } else if (state == IDLE) {
                    // onStartCommand shows the newest status.
                    context.startForegroundService(new Intent(context, TransferService.class));
                    state = STARTING;
                }
                return "ok";
            } catch (Exception e) {
                // ForegroundServiceStartNotAllowedException (Android 12+)
                // from the background, or a SecurityException.
                Log.w(TAG, "could not start: " + e);
                return e.toString();
            }
        }
    }

    /** Stops the service and takes its notification away. */
    public static void hide(Context context) {
        synchronized (LOCK) {
            releaseWifi();
            if (state == STARTING) {
                stopWhenStarted = true;
                return;
            }
            if (state != RUNNING) {
                return;
            }
            state = IDLE;
            try {
                context.stopService(new Intent(context, TransferService.class));
            } catch (Exception e) {
                Log.w(TAG, "could not stop: " + e);
            }
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        synchronized (LOCK) {
            // Every startForegroundService must be answered with
            // startForeground, even one that is to stop at once.
            Notification notification = build(this);
            try {
                foreground(notification, lastMoving);
            } catch (Exception e) {
                Log.w(TAG, "could not run in the foreground: " + e);
                state = IDLE;
                stopWhenStarted = false;
                stopSelf();
                return START_NOT_STICKY;
            }
            if (stopWhenStarted) {
                stopWhenStarted = false;
                state = IDLE;
                stopForeground(STOP_FOREGROUND_REMOVE);
                stopSelf();
            } else {
                state = RUNNING;
                running = this;
            }
        }
        // Not restarted by the system: a process started again has no
        // engine until the app opens, which starts the service again.
        return START_NOT_STICKY;
    }

    /**
     * In the foreground with {@code n}: reachable by nearby devices
     * ({@code connectedDevice}) and, while files move, a data transfer
     * ({@code dataSync}, which Android 15 caps at six hours a day).
     */
    void foreground(Notification n, boolean moving) {
        if (Build.VERSION.SDK_INT >= 29) {
            int type = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE;
            if (moving) {
                type |= ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC;
            }
            startForeground(ID, n, type);
        } else {
            startForeground(ID, n);
        }
        runningMoving = moving;
    }

    @Override
    public void onDestroy() {
        synchronized (LOCK) {
            if (running == this) {
                running = null;
            }
        }
        super.onDestroy();
    }

    /**
     * Android 15 caps data-sync services at six hours a day: the transfer
     * goes on as long as the app is in front; the service stops.
     */
    @Override
    public void onTimeout(int startId, int fgsType) {
        synchronized (LOCK) {
            state = IDLE;
            running = null;
        }
        stopSelf();
    }

    /** The next button pressed within {@code millis}, or {@code ""}. */
    public static String nextAction(String millis) {
        try {
            String next = ACTIONS.poll(Long.parseLong(millis), TimeUnit.MILLISECONDS);
            return next != null ? next : "";
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return "";
        }
    }

    /** Whether the app's screen is in front (its own screen then says what happens). */
    static boolean inFront() {
        ActivityManager.RunningAppProcessInfo info = new ActivityManager.RunningAppProcessInfo();
        ActivityManager.getMyMemoryState(info);
        return info.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
                || info.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_VISIBLE;
    }

    /**
     * A request ({@code id} in hexadecimal) waiting for an answer, with
     * Accept and Decline, while the app is not in front: it pops up.
     */
    public static void request(Context context, String id, String title, String text) {
        if (inFront()) {
            return;
        }
        try {
            channel(context, REQUESTS, "Requests", "Devices that want to send you files",
                    NotificationManager.IMPORTANCE_HIGH);
            Notification.Builder b = new Notification.Builder(context, REQUESTS)
                    .setSmallIcon(android.R.drawable.stat_sys_download)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setStyle(new Notification.BigTextStyle().bigText(text))
                    .setCategory(Notification.CATEGORY_MESSAGE)
                    .setAutoCancel(true)
                    .setTimeoutAfter(5 * 60 * 1000)
                    .addAction(action(context, "decline", id, "Decline"))
                    .addAction(action(context, "accept", id, "Accept"));
            open(context, b);
            manager(context).notify(id, REQUEST_ID, b.build());
        } catch (Exception e) {
            Log.w(TAG, "request: " + e);
        }
    }

    /** The request {@code id} was answered, or went away. */
    public static void requestGone(Context context, String id) {
        try {
            manager(context).cancel(id, REQUEST_ID);
        } catch (Exception e) {
            Log.w(TAG, "request gone: " + e);
        }
    }

    /** A transfer ({@code id}) ended while the app is not in front. */
    public static void finished(Context context, String id, String title, String text) {
        if (inFront()) {
            return;
        }
        try {
            channel(context, DONE, "Finished transfers", "Files received or sent while DexDrop was closed",
                    NotificationManager.IMPORTANCE_DEFAULT);
            Notification.Builder b = new Notification.Builder(context, DONE)
                    .setSmallIcon(android.R.drawable.stat_sys_download_done)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setAutoCancel(true);
            open(context, b);
            manager(context).notify(id, DONE_ID, b.build());
        } catch (Exception e) {
            Log.w(TAG, "finished: " + e);
        }
    }

    /** A button that sends {@code name} and {@code arg} to {@link TransferActions}. */
    private static Notification.Action action(Context context, String name, String arg, String label) {
        Intent intent = new Intent(context, TransferActions.class)
                .setAction(TransferActions.ACTION)
                .putExtra(TransferActions.NAME, name)
                .putExtra(TransferActions.ARG, arg);
        PendingIntent pending = PendingIntent.getBroadcast(
                context,
                (name + arg).hashCode(),
                intent,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Action.Builder(null, label, pending).build();
    }

    /** A tap on the notification opens the app. */
    private static void open(Context context, Notification.Builder b) {
        Intent open = context.getPackageManager().getLaunchIntentForPackage(context.getPackageName());
        if (open != null) {
            open.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            b.setContentIntent(PendingIntent.getActivity(
                    context, 0, open, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
        }
    }

    private static void channel(Context context, String id, String name, String about, int importance) {
        NotificationManager manager = manager(context);
        if (manager.getNotificationChannel(id) == null) {
            NotificationChannel channel = new NotificationChannel(id, name, importance);
            channel.setDescription(about);
            channel.setShowBadge(false);
            manager.createNotificationChannel(channel);
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    /** Takes the Wi-Fi locks, once; a failure leaves Wi-Fi as it was. */
    private static void holdWifi(Context context) {
        if (lowLatency != null || highPerf != null) {
            return;
        }
        try {
            WifiManager wifi = (WifiManager)
                    context.getApplicationContext().getSystemService(Context.WIFI_SERVICE);
            if (wifi == null) {
                return;
            }
            if (Build.VERSION.SDK_INT >= 29) {
                lowLatency = wifi.createWifiLock(
                        WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "DexDrop:transfer-low-latency");
                lowLatency.setReferenceCounted(false);
                lowLatency.acquire();
            }
            if (Build.VERSION.SDK_INT < 34) {
                highPerf = wifi.createWifiLock(
                        WifiManager.WIFI_MODE_FULL_HIGH_PERF, "DexDrop:transfer-high-perf");
                highPerf.setReferenceCounted(false);
                highPerf.acquire();
            }
        } catch (Exception e) {
            // No WAKE_LOCK or no Wi-Fi: transfers go on as before.
            Log.w(TAG, "no Wi-Fi lock: " + e);
        }
    }

    /** Lets Wi-Fi save power again. */
    private static void releaseWifi() {
        for (WifiManager.WifiLock lock : new WifiManager.WifiLock[] {lowLatency, highPerf}) {
            try {
                if (lock != null && lock.isHeld()) {
                    lock.release();
                }
            } catch (Exception e) {
                Log.w(TAG, "could not release a Wi-Fi lock: " + e);
            }
        }
        lowLatency = null;
        highPerf = null;
    }

    private static NotificationManager manager(Context context) {
        return (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
    }

    /** The service's notification, from the newest status. */
    private static Notification build(Context context) {
        channel(context, CHANNEL, "Transfers", "Files moving to and from your devices",
                NotificationManager.IMPORTANCE_LOW);
        boolean progress = lastMoving || lastPercent >= 0;
        Notification.Builder builder = new Notification.Builder(context, CHANNEL)
                // The system's arrows: a launcher icon (adaptive) as the
                // small icon breaks Android 8.0's status bar.
                .setSmallIcon(lastUpload
                        ? android.R.drawable.stat_sys_upload
                        : android.R.drawable.stat_sys_download)
                .setContentTitle(lastTitle)
                .setContentText(lastText)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(progress ? Notification.CATEGORY_PROGRESS : Notification.CATEGORY_SERVICE);
        if (progress) {
            builder.setProgress(100, Math.max(lastPercent, 0), lastPercent < 0);
        }
        for (String line : lastActions.split("\n")) {
            int eq = line.indexOf('=');
            if (eq > 0) {
                builder.addAction(action(context, line.substring(0, eq), "", line.substring(eq + 1)));
            }
        }
        open(context, builder);
        if (Build.VERSION.SDK_INT >= 31) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        }
        return builder.build();
    }
}
