package dev.dexdrop;

import android.app.Activity;
import android.content.Context;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import java.lang.ref.WeakReference;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;

/**
 * Paints the system's tab bar (NSH's {@code nsh/mobile} {@code TabBar}, a
 * Material 3 navigation bar) in the app's background color. NSH 0.7.2 lets
 * an app set only its tint: it paints the bar's background in Material's
 * surface color (the wallpaper's, on Android 12 and later), which did not
 * match the app's pages. This finds the bar's view in the activity in front
 * and keeps its background the app's: before each frame it checks the
 * color, as NSH paints it again when the appearance changes.
 *
 * <p>The app's crate calls {@link #paint} with the color of the appearance
 * shown, and again when it changes. Without the bar (or with an NSH that
 * draws it otherwise) it does nothing.
 */
public final class BarPaint {
    private static final String TAG = "DexDropBar";
    /** The bar's view: NSH's component's own class, or one nested in it. */
    private static final String BAR = "com.longbridge.nsh.TabBarComponent";

    private static final Handler main = new Handler(Looper.getMainLooper());
    private static volatile int color;
    private static volatile boolean wanted;
    private static final List<WeakReference<View>> bars = new ArrayList<>();
    private static WeakReference<View> watched = new WeakReference<>(null);
    private static long searched;
    private static int tries;

    /** {@code context}: the application's, which NSH gives the Rust side. */
    public BarPaint(Context context) {}

    /** The bar's background from now on: {@code #RRGGBB} or {@code #AARRGGBB}. */
    public String paint(String hex) {
        try {
            color = Color.parseColor(hex);
        } catch (IllegalArgumentException e) {
            return "not a color: " + hex;
        }
        wanted = true;
        tries = 0;
        main.post(BarPaint::apply);
        return "";
    }

    private static void apply() {
        Activity activity = front();
        if (activity == null || activity.getWindow() == null) {
            // Not shown yet: tried again for a few seconds.
            if (tries++ < 20) main.postDelayed(BarPaint::apply, 250);
            return;
        }
        View decor = activity.getWindow().getDecorView();
        if (watched.get() != decor) {
            watched = new WeakReference<>(decor);
            decor.getViewTreeObserver().addOnPreDrawListener(() -> {
                keep(decor);
                return true;
            });
        }
        keep(decor);
    }

    /** Keeps each bar the app's color; looks for it again when none is shown. */
    private static void keep(View decor) {
        if (!wanted) return;
        boolean shown = false;
        for (WeakReference<View> ref : bars) {
            View bar = ref.get();
            if (bar != null && bar.isAttachedToWindow()) {
                shown = true;
                enforce(bar);
            }
        }
        long now = SystemClock.uptimeMillis();
        if (!shown && now - searched > 300) {
            searched = now;
            bars.clear();
            find(decor);
        }
    }

    private static void enforce(View bar) {
        Drawable background = bar.getBackground();
        if (!(background instanceof ColorDrawable) || ((ColorDrawable) background).getColor() != color) {
            bar.setBackgroundColor(color);
        }
    }

    private static void find(View view) {
        if (view.getClass().getName().startsWith(BAR) && view.getBackground() != null) {
            bars.add(new WeakReference<>(view));
            enforce(view);
            return;
        }
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) find(group.getChildAt(i));
        }
    }

    /** NSH's activity in front ({@code Permissions.front}, not public). */
    private static Activity front() {
        try {
            Method front = Class.forName("com.longbridge.nsh.Permissions").getDeclaredMethod("front");
            front.setAccessible(true);
            Object activity = front.invoke(null);
            return activity instanceof Activity ? (Activity) activity : null;
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(TAG, "no activity: " + e);
            return null;
        }
    }
}
