package dev.dexdrop;

import android.app.NotificationManager;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * The buttons of DexDrop's notifications (docs/BACKGROUND.md): Pause,
 * Resume, Stop, Turn off, and a request's Accept and Decline. Each press is
 * queued for the Rust side's background driver ({@link
 * TransferService#nextAction}), which turns it into the engine's commands;
 * a request's notification goes at once, so a press shows. Declared by
 * dexdrop-net's Cargo.toml: not exported, so only DexDrop's own
 * notifications reach it.
 */
public final class TransferActions extends BroadcastReceiver {
    static final String ACTION = "dev.dexdrop.TRANSFER_ACTION";
    static final String NAME = "name";
    static final String ARG = "arg";

    @Override
    public void onReceive(Context context, Intent intent) {
        String name = intent.getStringExtra(NAME);
        String arg = intent.getStringExtra(ARG);
        if (name == null) {
            return;
        }
        TransferService.ACTIONS.offer(name + "\n" + (arg != null ? arg : ""));
        if (arg != null && !arg.isEmpty()) {
            NotificationManager manager =
                    (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
            if (manager != null) {
                manager.cancel(arg, 0xDD02);
            }
        }
    }
}
