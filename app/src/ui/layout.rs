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

/// How far a scroll view's content fades out at an edge no line parts
/// from what is beside it (`fadingEdgeLength`; the Design Guides, "Scroll
/// edges": one short length across the app). The fade shows only while
/// there is more content beyond that edge, so a page at rest reads in full.
pub const SCROLL_FADE: f32 = 12.0;

/// The height of the system's tab bar on Android (Material 3 Expressive's
/// short bar since NSH 0.9; 80 dp before), above the system's navigation
/// (gesture handle or buttons), which it reaches under. A larger font size
/// makes it taller to keep its labels whole.
pub const ANDROID_TAB_BAR: f32 = 64.0;

/// Whether the app draws its own tab bar: in a narrow window on a desktop
/// or the web, which have no system tab bar. Phones show the system's
/// (iOS's in the app's colors; Android's Material bar in the theme's
/// background, which NSH 0.9 gives it).
pub fn drawn_tabs() -> bool {
    !mobile()
}

/// The height of the drawn tab bar.
pub fn drawn_tab_bar_height() -> f32 {
    DRAWN_TAB_BAR
}

/// How far above the window's bottom edge a bar floating over a page sits:
/// clear of the tab bar (the system's on iOS, about 96 pt with the home
/// indicator; Android's, 64 dp above its navigation; the drawn one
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

/// How far above the window's bottom edge a page's own bar sits: a tab's
/// root keeps clear of the tab bar ([`above_tab_bar`]); on phones a page
/// pushed in a tab has the whole height, as it hides the system's tab bar
/// (`hides_bottom_bar_when_pushed`, `shell::tab_stack`), and keeps clear
/// of the home indicator or the navigation only. Narrow desktop windows
/// keep their drawn bar on every page.
pub fn page_bottom(root: bool) -> f32 {
    if mobile() && !root {
        nsh_core::element::safe_area().bottom.0
    } else {
        above_tab_bar()
    }
}

/// Whether a tab bar shows at the window's foot now: a narrow window's
/// drawn one always; the system's on phones only while the shown tab is at
/// its root (a pushed page hides it). Tracked.
pub fn tab_bar_shown() -> bool {
    if crate::state::wide() {
        false
    } else if mobile() {
        crate::state::stack(crate::state::tab()).len() <= 1
    } else {
        true
    }
}

/// The bars pages keep at their foot (Home's Send and Receive, Send's Next,
/// the media browser's Add), by the page: its tab and its depth in the
/// tab's stack, with their height (each bar its own id: a page may have
/// more than one, shown in turn).
#[derive(Clone, Default, PartialEq)]
struct FootBars(Vec<(FootBar, f32)>);

type FootBar = (crate::state::Tab, usize, u64);

/// For a bar at a page's foot (`.on_layout(ui::foot_bar(..))`): keeps its
/// height for [`floating_bottom`], so what floats over every page sits
/// above it rather than over it, as the Design Guides put a phone's toast
/// ("above the bottom toolbar"). `tab`: the page's tab, else the tab shown
/// as the page is made (a pushed page's); the page is the top of that
/// tab's stack then. Forgotten when the bar goes.
pub fn foot_bar(tab: Option<crate::state::Tab>) -> impl Fn(&Bounds<Points>) + 'static {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tab = tab.unwrap_or_else(crate::state::tab_untracked);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let key: FootBar = (tab, crate::state::depth_untracked(tab), id);
    cleanup(move || {
        global::<FootBars>().update(|b| b.0.retain(|(k, _)| *k != key));
    });
    move |bounds: &Bounds<Points>| {
        let height = bounds.size.height.0;
        let bars = global::<FootBars>();
        let known = bars.with_untracked(|b| b.0.iter().find(|(k, _)| *k == key).map(|(_, h)| *h));
        if known != Some(height) {
            bars.update(|b| {
                b.0.retain(|(k, _)| *k != key);
                b.0.push((key, height));
            });
        }
    }
}

/// The height of the bar at the foot of the page shown (the tallest, if it
/// has several), 0 without one. Tracked.
fn shown_foot_bar() -> f32 {
    let tab = crate::state::tab();
    let depth = crate::state::stack(tab).len();
    global::<FootBars>().with(|b| {
        b.0.iter()
            .filter(|((t, d, _), _)| (*t, *d) == (tab, depth))
            .map(|(_, h)| *h)
            .fold(0.0, f32::max)
    })
}

/// Where something floating over every page (a toast, a banner) sits: above
/// the tab bar while it shows, else above the home indicator or the
/// navigation; and above the shown page's own bar at its foot
/// ([`foot_bar`]). Tracked.
pub fn floating_bottom() -> f32 {
    let bar = if tab_bar_shown() {
        above_tab_bar()
    } else {
        0.0
    };
    bar.max(nsh_core::element::safe_area().bottom.0) + shown_foot_bar()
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

thread_local! {
    /// The window's scope: its content's owner (`shell::shell`).
    static WINDOW_SCOPE: std::cell::Cell<Option<Owner>> = const { std::cell::Cell::new(None) };
}

/// Called by the window's content: what [`in_window`] runs belongs to it.
pub fn set_window_scope() {
    WINDOW_SCOPE.set(Some(Owner::current()));
    cleanup(|| WINDOW_SCOPE.set(None));
}

/// Runs `f` in the window's scope (detached while no window shows): a task
/// started there outlives the page, effect or menu that started it, and an
/// alert it shows is the window's, not the invisible app host's
/// (`main_window`).
pub fn in_window<R>(f: impl FnOnce() -> R) -> R {
    WINDOW_SCOPE.get().unwrap_or_else(Owner::detached).run(f)
}

/// One end of a shared transition (docs/animation, "Shared elements"): a
/// view keyed `key` with `sharedBounds`. When a view with the same key
/// leaves in the update this one comes in (a step of a page giving way to
/// the next, in place), this one starts at the frame the other showed at
/// and moves to its own with [`motion::shared`](super::motion::shared),
/// while the other fades out and this one fades in. Its content keeps its
/// own layout, so the views it holds should fill it the same way at both
/// ends (a full-width row, the same centre): then only the space it takes
/// changes while the two crossfade. Pairs form only within one update,
/// never across pages a stack pushes. With reduced motion it is placed at
/// once.
///
/// `end` names this end among its siblings (`Element::key`), differently
/// at each end: a region made again matches an unnamed element with the
/// old one of its kind and keeps that view, so nothing would leave and
/// nothing would pair.
pub fn shared_bounds(key: impl Into<std::sync::Arc<str>>, end: &'static str) -> View {
    let key: std::sync::Arc<str> = key.into();
    view()
        .key(end)
        .shared_bounds(Some(key))
        .shared_transition(Some(super::motion::shared()))
}
