package dev.dexdrop.scan;

import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import java.util.concurrent.TimeUnit;

/**
 * DexDrop's live QR scanner on Android (docs/SCANNING.md): opens
 * {@link ScannerActivity}, a full-screen camera with a viewfinder, and hands
 * its frames to the Rust side (crates/dexdrop-scan/src/android.rs), which
 * reads the QR code in them with the decoder DexDrop reads pictures with
 * ({@code dexdrop_core::invitation::read_qr_luma}) and says when to close.
 * The Java side knows nothing of invitations.
 *
 * <p>Called from Rust threads; the waiting methods block. Text answers are
 * {@code ok}, or {@code error} and why ({@code denied}, {@code no-camera}),
 * or {@code cancelled}, separated by newlines.
 *
 * <p>Build with scripts/build-aar.sh scan.
 */
public final class ScanBridge {
    private final Context context;

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public ScanBridge(Context context) {
        this.context = context.getApplicationContext();
    }

    /** {@code yes} when this device has a camera to scan with. */
    public String available() {
        return context.getPackageManager().hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY) ? "yes" : "no";
    }

    /**
     * Opens the scanner and waits until its camera runs ({@code ok}), the
     * user refuses the camera ({@code error\ndenied}), there is none
     * ({@code error\nno-camera}) or the user leaves ({@code cancelled}).
     */
    public String open() {
        ScannerActivity.Session session = ScannerActivity.begin();
        context.startActivity(new Intent(context, ScannerActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_NO_ANIMATION));
        try {
            String state = session.states.poll(10, TimeUnit.MINUTES);
            return state != null ? state : "cancelled";
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return "cancelled";
        }
    }

    /**
     * The next camera frame within {@code millis}: its width and height
     * (4 bytes each, big-endian), then its brightness, one byte a pixel, row
     * by row. {@code null} when none came in time; empty once the scanner
     * closed (the user cancelled or left).
     */
    public byte[] nextFrame(String millis) {
        ScannerActivity.Session session = ScannerActivity.current();
        if (session == null) {
            return new byte[0];
        }
        return session.next(Long.parseLong(millis));
    }

    /** Closes the scanner: a code was read. */
    public String close() {
        ScannerActivity.end();
        return "ok";
    }
}
