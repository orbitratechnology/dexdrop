//! The app's pages, one module per area.

pub mod apps;
pub mod close;
pub mod history;
pub mod home;
#[cfg(not(target_arch = "wasm32"))]
pub mod library;
pub mod mine;
/// The browser preview has no device media: Send uses the pickers.
#[cfg(target_arch = "wasm32")]
pub mod library {
    use nsh_core::prelude::*;

    pub use crate::state::Category;

    pub fn offered() -> bool {
        false
    }

    pub fn thumb_of(_path: &std::path::Path) -> Option<std::path::PathBuf> {
        None
    }

    pub fn page(_category: Category) -> impl IntoElement {
        view()
    }
}
pub mod profile;
pub mod receive;
#[cfg(not(target_arch = "wasm32"))]
pub mod recent;
pub mod tap;
/// The browser preview reads no device folders:
/// no Recent there.
#[cfg(target_arch = "wasm32")]
pub mod recent {
    use nsh_core::prelude::*;

    pub fn section() -> impl IntoElement {
        view()
    }
}
pub mod send;
pub mod settings;
pub mod transfer;
pub mod viewer;
pub mod webshare;

use nsh_core::prelude::*;

use crate::{
    state::{Route, Tab},
    ui::{self, space},
};

/// A page's title, which can follow what the page shows ("Sending", then
/// "Sent").
pub type Title = std::rc::Rc<dyn Fn() -> SharedString>;

/// A route's title and content.
pub fn page(tab: Tab, route: Route) -> (Title, AnyElement) {
    let fixed = |s: &'static str| -> Title { std::rc::Rc::new(move || s.into()) };
    match (tab, route) {
        (Tab::Share, Route::Root) => (fixed("DexDrop"), root(tab, || home::page().into_element())),
        (Tab::History, Route::Root) => (
            fixed("History"),
            root(tab, || history::page().into_element()),
        ),
        (Tab::Settings, Route::Root) => (
            fixed("Settings"),
            root(tab, || settings::page().into_element()),
        ),
        (_, Route::Send) => (fixed("Send"), send::page().into_element()),
        (_, Route::Devices) => (fixed("Send to"), send::devices_page().into_element()),
        (_, Route::Text) => (fixed("Text"), send::text_page().into_element()),
        (_, Route::Receive) => (fixed("Receive"), receive::page().into_element()),
        (_, Route::Transfer(id)) => (
            std::rc::Rc::new(move || transfer::title(id)),
            transfer::page(id).into_element(),
        ),
        (_, Route::Past(id)) => (fixed("Details"), history::past_page(id).into_element()),
        (_, Route::Viewer(path)) => {
            let name = viewer::title(&path);
            (
                std::rc::Rc::new(move || name.clone()),
                viewer::page(path).into_element(),
            )
        }
        (_, Route::Apps) => (fixed("Apps"), apps::page().into_element()),
        // One title for the categories the page switches between.
        (_, Route::Library(c)) => (fixed("Library"), library::page(c).into_element()),
        (_, Route::Avatar) => (fixed("Avatar"), profile::page().into_element()),
        (_, Route::Trusted) => (
            fixed("Trusted devices"),
            settings::trusted_page().into_element(),
        ),
    }
}

/// iOS: the actions a page shows as UIKit's own navigation-bar buttons
/// (ADR-023), as they are now; none for the others.
pub fn header_items(tab: Tab, route: &Route) -> Vec<nsh_core::element::header::HeaderItem> {
    match (tab, route) {
        (Tab::History, Route::Root) => history::header_items(),
        (_, Route::Past(id)) => history::past_header_items(id.clone()),
        (_, Route::Transfer(id)) => transfer::header_items(*id),
        _ => Vec::new(),
    }
}

thread_local! {
    /// The tab whose root page is being made: its [`body`] is the scroll
    /// view pressing the tab again scrolls to its top.
    static ROOT: std::cell::Cell<Option<Tab>> = const { std::cell::Cell::new(None) };
}

/// Makes `tab`'s root page.
fn root(tab: Tab, page: impl FnOnce() -> AnyElement) -> AnyElement {
    ROOT.set(Some(tab));
    let made = page();
    ROOT.set(None);
    made
}

/// A page's scrolling body: centered, padded, clear of the tab bar. A
/// tab's root page's scrolls to its top when the tab is pressed again
/// (`state::set_tab`).
pub fn body(content: impl IntoElement) -> impl IntoElement {
    let scroll = scroll();
    let made_for = ROOT.take();
    let root = made_for.is_some();
    let scroll = match made_for {
        Some(tab) => {
            let handle = element_ref();
            crate::state::set_root_scroll(tab, handle);
            scroll.element_ref(&handle)
        }
        None => scroll,
    };
    // The page paints the theme's background itself, so light and dark are
    // the same on every platform (the system's page colour differs).
    scroll
        .flex_1()
        // A tap on a button while the keyboard is up presses it (rather
        // than only hiding the keyboard), and a drag hides the keyboard
        // (docs/scrolling: "handled" for forms).
        .keyboard_taps(KeyboardTaps::Handled)
        .keyboard_dismiss_mode(KeyboardDismissMode::OnDrag)
        // Under the app's own header (the desktops' and the web's, with no
        // line beneath it) the content fades out rather than being cut at
        // a hard edge as it scrolls up (the Design Guides, "Scroll edges").
        // iOS and Android keep their system headers' own treatment.
        .fading_edge_length(move || nsh_core::FadingEdge {
            start: px(if ui::mobile() { 0.0 } else { ui::SCROLL_FADE }),
            end: px(0.0),
        })
        .bg(move || nsh_base::theme().background)
        .child(
            view()
                .w_full()
                .max_w(px(ui::content_width()))
                .self_center()
                .px(px(if ui::mobile() {
                    ui::PHONE_GUTTER
                } else {
                    space::XL
                }))
                .pt(px(space::S))
                // The tab bar floats over the bottom of a tab's root (phones,
                // narrow windows); a page pushed on a phone hides it.
                .pb(move || -> Length {
                    px(ui::page_bottom(root) + if ui::mobile() { 24.0 } else { space::XXL }).into()
                })
                .gap(px(space::XL))
                .child(content),
        )
}
