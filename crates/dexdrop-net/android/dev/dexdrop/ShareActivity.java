package dev.dexdrop;

import android.app.Activity;
import android.content.ClipData;
import android.content.ComponentName;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/**
 * DexDrop in the system's share sheet ({@code ACTION_SEND} and
 * {@code ACTION_SEND_MULTIPLE}, any type): the shared {@code content://}
 * URIs are kept as they are, to be read where they are like the documents
 * picked in the app ({@link AssetsBridge#takeShared}), with no copy and no
 * size limit. NSH's own share receiver copies each file into the cache and
 * leaves out files over 256 MB, so a large video shared to the app did
 * nothing. Declared by dexdrop-net's Cargo.toml ([package.metadata.nsh.android]
 * application): exported for the share sheet, invisible, out of the recents.
 *
 * <p>The app's activity gets the URIs in an intent of its own
 * ({@link #SHARED}, which NSH leaves alone), with the read permission: the
 * grant then lasts as long as the app's task, not this activity's, which
 * ends at once.
 */
public final class ShareActivity extends Activity {
    /** The action the app's activity receives the shared URIs with. */
    static final String SHARED = "dev.dexdrop.SHARED";
    private static final int MAX_ITEMS = 10_000;
    private static final Set<Uri> pending = new LinkedHashSet<>();

    /** The URIs shared since the last call, oldest first. */
    static synchronized List<Uri> take() {
        List<Uri> out = new ArrayList<>(pending);
        pending.clear();
        return out;
    }

    private static synchronized void add(List<Uri> uris) {
        for (Uri uri : uris) {
            if (pending.size() >= MAX_ITEMS) break;
            pending.add(uri);
        }
    }

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved == null) handle(getIntent());
        finish();
        overridePendingTransition(0, 0);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handle(intent);
        finish();
        overridePendingTransition(0, 0);
    }

    private void handle(Intent intent) {
        if (intent == null) return;
        String action = intent.getAction();
        if (!Intent.ACTION_SEND.equals(action) && !Intent.ACTION_SEND_MULTIPLE.equals(action)) return;
        List<Uri> uris = streams(intent);
        // Never DexDrop's own providers: another app could otherwise make it
        // send its private files (a confused deputy), as NSH's receiver
        // also refuses.
        uris.removeIf(this::ours);
        if (uris.isEmpty()) return;
        add(uris);
        // The app's own activity, brought forward (it is single-task) with
        // the grant: NSH hands it no file for this action.
        Intent launch = getPackageManager().getLaunchIntentForPackage(getPackageName());
        ComponentName main = launch == null ? null : launch.getComponent();
        if (main == null) return;
        Intent open = new Intent(SHARED)
                .setComponent(main)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_GRANT_READ_URI_PERMISSION);
        ClipData clip = null;
        for (Uri uri : uris) {
            if (clip == null) {
                clip = ClipData.newRawUri("", uri);
            } else {
                clip.addItem(new ClipData.Item(uri));
            }
        }
        open.setClipData(clip);
        try {
            startActivity(open);
        } catch (SecurityException e) {
            // The read grant could not be passed on (a provider that lets
            // this app read an item but not grant it again). The app holds
            // the grant it was given already: it is brought forward without
            // passing it, and takes the URIs from the pending set.
            try {
                startActivity(new Intent(SHARED)
                        .setComponent(main)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            } catch (Exception ignored) {
                // Without the app's activity the URIs wait for the app to start.
            }
        } catch (Exception e) {
            // Without the app's activity the URIs wait for the app to start.
        }
    }

    /** Whether a provider of this app serves {@code uri}. */
    private boolean ours(Uri uri) {
        String authority = uri.getAuthority();
        if (authority == null) return true;
        try {
            android.content.pm.ProviderInfo provider =
                    getPackageManager().resolveContentProvider(authority, 0);
            return provider == null || getPackageName().equals(provider.packageName);
        } catch (RuntimeException e) {
            return true;
        }
    }

    /** The streams of a share: {@code EXTRA_STREAM}, else the clip's items, each once. */
    @SuppressWarnings("deprecation")
    private static List<Uri> streams(Intent intent) {
        Set<Uri> found = new LinkedHashSet<>();
        try {
            if (Intent.ACTION_SEND.equals(intent.getAction())) {
                Uri one = Build.VERSION.SDK_INT >= 33
                        ? intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri.class)
                        : (Uri) intent.getParcelableExtra(Intent.EXTRA_STREAM);
                if (one != null) found.add(one);
            } else {
                ArrayList<Uri> list = Build.VERSION.SDK_INT >= 33
                        ? intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri.class)
                        : intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
                if (list != null) found.addAll(list);
            }
        } catch (RuntimeException e) {
            // A malformed extra: the clip below may still hold the items.
        }
        ClipData clip = intent.getClipData();
        for (int i = 0; clip != null && i < clip.getItemCount(); i++) {
            Uri uri = clip.getItemAt(i).getUri();
            if (uri != null) found.add(uri);
        }
        // Only what a provider serves: never a file path the sender chose.
        found.removeIf(uri -> !"content".equals(uri.getScheme()));
        return new ArrayList<>(found);
    }
}
