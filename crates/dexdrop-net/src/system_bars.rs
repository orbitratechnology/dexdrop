//! The system's bars in the app's colors where the platform lets an app
//! say so only in part: Android's tab bar (NSH's native `TabBar`, a
//! Material 3 navigation bar) takes the app's background color
//! (`android/dev/dexdrop/BarPaint.java`); NSH 0.7.2 sets only its tint.

/// Paints Android's tab bar `hex` (`#RRGGBB`); nothing elsewhere.
pub fn tab_bar_color(hex: &str) {
    #[cfg(target_os = "android")]
    {
        static BRIDGE: crate::jvm::Bridge = crate::jvm::Bridge::new("dev.dexdrop.BarPaint");
        // The bar shows before the engine starts (where the app says NSH
        // set the Java VM): NSH sets it before any app code runs, so it is
        // said here too (run 46612109868: "Android's services are not
        // reachable", the bar left in Material's color).
        crate::use_android_context();
        if let Err(why) = BRIDGE.call("paint", &[hex]) {
            tracing::warn!("tab bar color: {why}");
        }
    }
    #[cfg(not(target_os = "android"))]
    let _ = hex;
}
