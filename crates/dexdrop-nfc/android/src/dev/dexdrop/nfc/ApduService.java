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
 * <p>With no table (nothing shared: the app is in the background or reading,
 * or its process was started for this service alone) every
 * command answers {@code 6A82}, not found, so a reader learns this phone
 * shares nothing.
 *
 * <p>Declared in nfc.aar's manifest (scripts/build-aar.sh nfc): exported to
 * the system only, which binds it with {@code BIND_NFC_SERVICE}.
 */
public final class ApduService extends HostApduService {
    private static final byte[] NOT_FOUND = {(byte) 0x6A, (byte) 0x82};

    /** The table being shared, or {@code null}. */
    private static volatile Map<String, byte[]> table;

    static void share(Map<String, byte[]> shared) {
        table = shared;
    }

    /**
     * On the main thread, as Android calls it: a lookup in a table made
     * beforehand, so it answers at once and never blocks. Never throws: a
     * reader gets "not found" for anything it cannot answer.
     */
    @Override
    public byte[] processCommandApdu(byte[] apdu, Bundle extras) {
        try {
            Map<String, byte[]> shared = table;
            if (shared == null || apdu == null || apdu.length < 4) {
                return NOT_FOUND;
            }
            byte[] response = shared.get(NfcBridge.hex(withoutLe(apdu)));
            return response != null ? response : NOT_FOUND;
        } catch (Throwable e) {
            return NOT_FOUND;
        }
    }

    /**
     * The reader moved away ({@code DEACTIVATION_LINK_LOSS}) or selected
     * another application ({@code DEACTIVATION_DESELECTED}). Nothing to end:
     * each command is answered on its own, and the reader reads again.
     */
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
