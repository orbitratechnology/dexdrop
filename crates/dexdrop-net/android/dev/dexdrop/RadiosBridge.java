package dev.dexdrop;

import android.Manifest;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.location.LocationManager;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.provider.Settings;
import android.util.Log;

/**
 * Whether Bluetooth, Wi-Fi and location are there and on, and Android's own
 * ways to turn them on (crates/dexdrop-net/src/radios.rs).
 *
 * <p>Each state is {@code missing} (no such hardware: never asked for),
 * {@code off}, {@code on}, or {@code blocked} (the app may not ask: a
 * permission is missing). Asking answers {@code asked} (Android shows its
 * dialog or panel), {@code on} (turned on with no dialog), or {@code !} and
 * why it could not.
 */
public final class RadiosBridge {
    private static final String TAG = "DexDropRadios";

    private final Context context;

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public RadiosBridge(Context context) {
        this.context = context;
    }

    private boolean has(String feature) {
        return context.getPackageManager().hasSystemFeature(feature);
    }

    private boolean allowed(String permission) {
        return context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }

    private BluetoothAdapter adapter() {
        BluetoothManager manager =
                (BluetoothManager) context.getSystemService(Context.BLUETOOTH_SERVICE);
        return manager == null ? null : manager.getAdapter();
    }

    /** Bluetooth LE: what DexDrop finds devices and hands over with. */
    public String bluetooth() {
        BluetoothAdapter adapter = adapter();
        if (adapter == null || !has(PackageManager.FEATURE_BLUETOOTH_LE)) {
            return "missing";
        }
        try {
            return adapter.isEnabled() ? "on" : "off";
        } catch (SecurityException e) {
            return "blocked";
        }
    }

    /** Wi-Fi: the network in common, Wi-Fi Aware and Wi-Fi Direct. */
    public String wifi() {
        WifiManager wifi = (WifiManager) context.getSystemService(Context.WIFI_SERVICE);
        if (wifi == null || !has(PackageManager.FEATURE_WIFI)) {
            return "missing";
        }
        return wifi.isWifiEnabled() ? "on" : "off";
    }

    /**
     * Location services, which Android 11 and earlier need on for a
     * Bluetooth scan to find anything and for Wi-Fi Direct; Android 12 and
     * later do not ({@code missing} there: never asked for).
     */
    public String location() {
        if (Build.VERSION.SDK_INT >= 31) {
            return "missing";
        }
        LocationManager manager =
                (LocationManager) context.getSystemService(Context.LOCATION_SERVICE);
        if (manager == null) {
            return "missing";
        }
        if (Build.VERSION.SDK_INT >= 28) {
            return manager.isLocationEnabled() ? "on" : "off";
        }
        return manager.isProviderEnabled(LocationManager.GPS_PROVIDER)
                || manager.isProviderEnabled(LocationManager.NETWORK_PROVIDER) ? "on" : "off";
    }

    /** Android's dialog: "DexDrop wants to turn on Bluetooth", Allow. */
    public String askBluetooth() {
        if (Build.VERSION.SDK_INT >= 31 && !allowed(Manifest.permission.BLUETOOTH_CONNECT)) {
            return "!permission";
        }
        return start(new Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE));
    }

    /**
     * Android 10 and later: the Wi-Fi panel, one switch over the app (apps
     * cannot turn Wi-Fi on themselves). Before: turned on directly.
     */
    @SuppressWarnings("deprecation")
    public String askWifi() {
        if (Build.VERSION.SDK_INT < 29) {
            WifiManager wifi = (WifiManager) context.getSystemService(Context.WIFI_SERVICE);
            if (wifi != null && wifi.setWifiEnabled(true)) {
                return "on";
            }
            return start(new Intent(Settings.ACTION_WIFI_SETTINGS));
        }
        return start(new Intent(Settings.Panel.ACTION_WIFI));
    }

    /** The system's location settings: Android has no dialog of its own
     *  for this without Google's libraries. */
    public String askLocation() {
        return start(new Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS));
    }

    private String start(Intent intent) {
        try {
            context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            return "asked";
        } catch (RuntimeException e) {
            Log.w(TAG, "could not ask: " + e);
            return "!" + e.getMessage();
        }
    }
}
