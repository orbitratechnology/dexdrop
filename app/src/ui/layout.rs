//! Platform fit: hit targets, the tab bars, content widths.

use nsh_core::prelude::*;

use crate::state::desktop_platform;

/// The smallest hit target: 44 pt on iOS, 48 dp on Android, compact on
/// pointer-driven desktops (PRD 7.7). A browser follows its device: 44 on
/// a phone or tablet (touch, or a narrow viewport), compact only in NSH's
/// desktop idiom (a mouse and a wide viewport).
pub fn hit() -> f32 {
    match os().name() {
        "android" => 48.0,
        "ios" => 44.0,
        "web" if !nsh_core::element::is_desktop() => 44.0,
        _ => 36.0,
    }
}

/// The user chose large system text (NSH's `font_scale`): rows of
/// labelled controls go one above the other so their labels fit.
pub fn large_text() -> bool {
    font_scale() > 1.3
}

/// Whether this is a phone or tablet (iOS, Android).
pub fn mobile() -> bool {
    matches!(os().name(), "ios" | "android")
}

/// The height of the tab bar a narrow window draws (desktops, the web).
pub const DRAWN_TAB_BAR: f32 = 56.0;

/// The height of the system's tab bar on Android (Material 3's), above the
/// system's navigation (gesture handle or buttons), which it reaches under.
pub const ANDROID_TAB_BAR: f32 = 80.0;

/// Whether the app draws its own tab bar: in a narrow window on a desktop
/// or the web, which have no system tab bar. Phones show the system's
/// (iOS's in the app's colors; Android's Material bar painted in the app's
/// background, `dexdrop_net::system_bars`).
pub fn drawn_tabs() -> bool {
    !mobile()
}

/// The height of the drawn tab bar.
pub fn drawn_tab_bar_height() -> f32 {
    DRAWN_TAB_BAR
}

/// How far above the window's bottom edge a bar floating over a page sits:
/// clear of the tab bar (the system's on iOS, about 96 pt with the home
/// indicator; Android's, 80 dp above its navigation; the drawn one
/// elsewhere), or at the edge when a sidebar holds the tabs.
pub fn above_tab_bar() -> f32 {
    if crate::state::wide() {
        0.0
    } else if os() == nsh_core::platform::Os::Android {
        ANDROID_TAB_BAR + nsh_core::element::safe_area().bottom.0
    } else if !drawn_tabs() {
        96.0
    } else {
        drawn_tab_bar_height()
    }
}

/// Page content width on desktops.
pub fn content_width() -> f32 {
    if desktop_platform() { 720.0 } else { 640.0 }
}

/// Whether the app draws its window's title bar: on the desktops, whose
/// main window hides the system's (set on the window in `App`); not on
/// phones or the web.
pub fn own_title_bar() -> bool {
    desktop_platform()
}

/// A row of the window's own title bar (`nsh_base::title_bar`): as tall as
/// the system's title bar area, draggable (a double click does what the
/// system's does), its content kept clear of the window controls where it
/// meets them; `id` is its test id. Nothing on phones and the web.
pub fn window_bar(id: &str, content: impl IntoElement + 'static) -> AnyElement {
    if !own_title_bar() {
        return view().into_element();
    }
    view()
        .test_id(id)
        // The app's padding on a view inside the bar: the bar's own padding
        // is the room it keeps for the window controls, which a padding set
        // on it would replace (docs/title-bar).
        .child(
            nsh_base::title_bar().child(
                view()
                    .flex_1()
                    .flex_row()
                    .items_center()
                    .px(px(super::space::M))
                    .child(content),
            ),
        )
        .into_element()
}
