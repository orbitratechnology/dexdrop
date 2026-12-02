package dev.dexdrop.nfc;

import android.nfc.cardemulation.HostApduService;
import android.os.Bundle;
import java.util.Map;

/**
 * DexDrop's card (docs/NFC.md): Android routes the commands a reader sends
 * after selecting DexDrop's application ID ({@code F0444558445250},
 * res/xml/dexdrop_apdu_service.xml) here, and this service answers them from
 * the table {@link NfcBridge#share} set: each command, without its expected
 * length, with its response, made by the Rust side
 * ({@code dexdrop_core::nfc::Card}). It holds no protocol of its own.
 *
 * <p>With no table (nothing shared: the app is not on Receive or a shown
 * invitation, or its process was started for this service alone) every
 * command answers {@code 6A82}, not found, so a reader learns this phone
 * shares nothing.
 *
 * <p>Declared in nfc.aar's manifest (scripts/build-nfc-aar.sh): exported to
 * the system only, which binds it with {@code BIND_NFC_SERVICE}.
 */
public final class ApduService extends HostApduService {
    private static final byte[] NOT_FOUND = {(byte) 0x6A, (byte) 0x82};

    /** The table being shared, or {@code null}. */
    private static volatile Map<String, byte[]> table;

    static void share(Map<String, byte[]> shared) {
        table = shared;
    }

    @Override
    public byte[] processCommandApdu(byte[] apdu, Bundle extras) {
        Map<String, byte[]> shared = table;
        if (shared == null || apdu == null) {
            return NOT_FOUND;
        }
        byte[] response = shared.get(NfcBridge.hex(withoutLe(apdu)));
        return response != null ? response : NOT_FOUND;
    }

    @Override
    public void onDeactivated(int reason) {}

    /**
     * {@code apdu} without its expected length, as
     * {@code dexdrop_core::nfc::without_le}: readers send it or not.
     */
    static byte[] withoutLe(byte[] apdu) {
        int n = apdu.length;
        int keep = n;
        if (n == 5) {
            keep = 4; // Header and Le.
        } else if (n > 5 && n == 6 + (apdu[4] & 0xFF)) {
            keep = n - 1; // Header, Lc, data and Le.
        }
        byte[] out = new byte[keep];
        System.arraycopy(apdu, 0, out, 0, keep);
        return out;
    }
}
