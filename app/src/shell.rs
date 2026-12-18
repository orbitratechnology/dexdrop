//! The app shell: on phones the system's tab bar (Liquid Glass on iOS 26,
//! Material 3 on Android) over one native navigation stack per tab; on
//! desktops a sidebar beside the same stacks, whose pages draw their own
//! header. Overlays every page shares: an incoming request, dialogs and
//! toasts.

use dexdrop_core::api::{Command, NoticeKind, TransferState};
use nsh_base::{nav_page, nav_stack, theme};
use nsh_core::{
    element::{AccessibilityRole, NavPage},
    mobile::{TabBarItem, TabIcon, tab_bar},
    prelude::*,
};

use crate::state::engine;
use crate::ui::Edge as _;
use crate::{
    bridge, pages,
    state::{Route, Sheet, Tab, pop, set_tab, sheet, stack, tab, toasts, truncate, wide},
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// Desktop keyboard shortcuts (PRD 7.3); `mod` is Cmd on Apple platforms
/// and Ctrl elsewhere.
fn shortcuts() {
    on_key("mod+o", |_| send_files());
    on_key("mod+shift+o", |_| send_folder());
    // The menu's Receive, here too: Windows and Linux show no menu bar
    // while the app draws its own title bar (docs/nsh-desktop), so every
    // menu shortcut is bound as a key as well.
    on_key("mod+r", |_| crate::state::open(Tab::Share, Route::Receive));
    on_key("mod+1", |_| set_tab(Tab::Share));
    on_key("mod+2", |_| set_tab(Tab::History));
    on_key("mod+3", |_| set_tab(Tab::Settings));
    on_key("mod+,", |_| set_tab(Tab::Settings));
    // Home: S or ↑ for Send, R or ↓ for Receive (Send above Receive in
    // reading order); ← and → go back and forward everywhere.
    let home = || {
        crate::state::showing(Tab::Share, |r| *r == Route::Root)
            && sheet().with_untracked(|s| *s == Sheet::None)
    };
    for key in ["s", "up"] {
        on_key(key, move |_| {
            if home() {
                crate::state::push(Route::Send)
            }
        });
    }
    for key in ["r", "down"] {
        on_key(key, move |_| {
            if home() {
                crate::state::push(Route::Receive)
            }
        });
    }
    // Paste files or an image to send them (ADR-022): anywhere in the
    // window, not while a text field has the focus (NSH keeps the key for
    // it) or a sheet is up.
    on_key("mod+v", |_| {
        if sheet().with_untracked(|s| *s == Sheet::None) {
            crate::paste::paste();
        }
    });
}

/// Opens Send and the system's file dialog (PRD 7.3: Cmd/Ctrl+O).
fn send_files() {
    crate::state::open(Tab::Share, Route::Send);
    pages::send::choose(nsh_core::file_dialog::OpenDialog::files());
}

fn send_folder() {
    crate::state::open(Tab::Share, Route::Send);
    pages::send::choose(nsh_core::file_dialog::OpenDialog::folders());
}

/// The application menu on macOS, Windows and Linux (PRD 7.3, 10.3), with
/// the shortcuts the app's keys also take; nothing on phones.
pub(crate) fn application_menu() {
    use nsh_core::{
        desktop::MenuRole,
        element::desktop::{MenuItem, set_application_menu},
        platform::Os,
    };
    let mac = nsh_core::element::os() == Os::MacOs;
    let mut menus = Vec::new();
    if mac {
        menus.push(MenuItem::submenu(
            "DexDrop",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::separator(),
                MenuItem::new("Settings…")
                    .shortcut("mod+,")
                    .on_select(|| set_tab(Tab::Settings)),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Hide),
                MenuItem::role(MenuRole::HideOthers),
                MenuItem::role(MenuRole::ShowAll),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ));
    }
    let mut file = vec![
        MenuItem::new("Send Files…")
            .shortcut("mod+o")
            .on_select(send_files),
        MenuItem::new("Send Folder…")
            .shortcut("mod+shift+o")
            .on_select(send_folder),
        MenuItem::new("Receive")
            .shortcut("mod+r")
            .on_select(|| crate::state::open(Tab::Share, Route::Receive)),
        MenuItem::separator(),
    ];
    if mac {
        file.push(MenuItem::role(MenuRole::Close));
    } else {
        file.push(
            MenuItem::new("Settings")
                .shortcut("mod+,")
                .on_select(|| set_tab(Tab::Settings)),
        );
        file.push(MenuItem::separator());
        file.push(MenuItem::role(MenuRole::Quit).label("Exit"));
    }
    menus.push(MenuItem::submenu("File", file));
    // Copy and paste in text fields (the code entry, renaming) need these.
    menus.push(MenuItem::submenu(
        "Edit",
        [
            MenuItem::role(MenuRole::Undo),
            MenuItem::role(MenuRole::Redo),
            MenuItem::separator(),
            MenuItem::role(MenuRole::Cut),
            MenuItem::role(MenuRole::Copy),
            MenuItem::role(MenuRole::Paste),
            MenuItem::role(MenuRole::SelectAll),
        ],
    ));
    let mut view_menu = vec![
        MenuItem::new("Share")
            .shortcut("mod+1")
            .on_select(|| set_tab(Tab::Share)),
        MenuItem::new("History")
            .shortcut("mod+2")
            .on_select(|| set_tab(Tab::History)),
        MenuItem::new("Settings")
            .shortcut("mod+3")
            .on_select(|| set_tab(Tab::Settings)),
    ];
    if mac {
        view_menu.push(MenuItem::separator());
        view_menu.push(MenuItem::role(MenuRole::ToggleFullScreen));
    }
    menus.push(MenuItem::submenu("View", view_menu));
    if mac {
        menus.push(MenuItem::submenu(
            "Window",
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
            ],
        ));
    }
    set_application_menu(menus);
}

/// Quitting while files move (Cmd+Q, Ctrl+Q, the menu's Quit, and a
/// logout, restart or shutdown of the computer: ADR-022): ask first, as
/// docs/nsh-desktop has an app with a running upload do; with nothing
/// moving it quits at once. Cancel cancels the request, a logout or
/// shutdown included (unanswered, the system's gives up after 110 s).
/// However the app stops, the engine is told to shut down (a direct link
/// it hosts ends, peers and relays hear goodbye).
pub(crate) fn quit_guard() {
    use nsh_core::{
        desktop::QuitRequestOptions,
        element::desktop::{
            cancel_quit_request, on_app_quit, on_quit_request, quit, set_quit_request_options,
        },
    };
    if !crate::state::desktop_platform() {
        return;
    }
    set_quit_request_options(QuitRequestOptions::default().system(true));
    on_quit_request(|| {
        let moving = engine::transfers().with_untracked(|engine::Transfers(t)| {
            t.iter().filter(|t| !t.state.is_finished()).count()
        });
        if moving == 0 {
            quit();
            return;
        }
        let what = if moving == 1 {
            "A transfer is still running.".to_owned()
        } else {
            format!("{moving} transfers are still running.")
        };
        // The window may be closed (DexDrop in the menu bar): it comes
        // forward, and the alert is its own.
        crate::tray::show();
        ui::in_window(move || {
            let answer = nsh_base::alert_dialog()
                .title("Quit DexDrop?")
                .description(format!(
                    "{what} Quitting stops it; it can be sent again later."
                ))
                .cancel("cancel", "Cancel")
                .destructive("quit", "Quit")
                .show();
            spawn(async move {
                if answer
                    .await
                    .is_ok_and(|a| a.action.as_deref() == Some("quit"))
                {
                    quit();
                } else {
                    cancel_quit_request();
                }
            });
        });
    });
    on_app_quit(|| {
        bridge::send(Command::Shutdown);
        std::future::ready(())
    });
}

/// The window's content. What the app does whatever window shows (the
/// menu, the device's events, files handed to it) starts once in
/// [`crate::App`]: a window's scope ends when it closes (docs/nsh-desktop:
/// "Closing a window destroys only that window and disposes its signals
/// and effects"), and the menu-bar extra keeps the app running.
pub fn shell() -> impl IntoElement {
    // What the app starts for the window (alerts, tasks) belongs to it.
    ui::set_window_scope();
    shortcuts();
    // Android: a phone held to this one can send to it (docs/NFC.md).
    pages::tap::keep_sharing();
    // A device held close is sent to (ADR-019).
    pages::close::watch();
    // Bluetooth and Wi-Fi asked for when off (ADR-021): the window's, as
    // its alert is the window's (shown again when it opens again).
    crate::radios::watch();
    let dragging = crate::state::dragging;
    // Files dropped anywhere in the window go to Send: one target around
    // everything, so whatever is under the pointer leads to it (Windows
    // looks for the nearest target above the view under the pointer and
    // refuses the drop when there is none on the way).
    view()
        .test_id("drop-target")
        .flex_1()
        .bg(move || theme().background)
        .on_file_drag_enter(move |_: &FileDragEvent| dragging().set(crate::state::Dragging(true)))
        .on_file_drag_leave(move || dragging().set(crate::state::Dragging(false)))
        .on_file_drop(move |event: &FileDropEvent| {
            dragging().set(crate::state::Dragging(false));
            let paths = pages::send::file_paths(&event.uris);
            if paths.is_empty() {
                return;
            }
            pages::send::select(paths);
            if !crate::state::showing(Tab::Share, |r| *r == Route::Send) {
                crate::state::open(Tab::Share, Route::Send);
            }
        })
        .child(when(wide, desktop).otherwise(phone))
        // Send shows its own drop zone; elsewhere, what dropping does.
        .child(when(
            move || dragging().get().0 && !crate::state::showing(Tab::Share, |r| *r == Route::Send),
            drop_hint,
        ))
        // My Devices (ADR-026): adding one, and a device asking.
        .child(pages::mine::add_sheet())
        .child(pages::mine::request_sheet())
        .child(pages::webshare::sheet())
        .child(pages::tap::overlay())
        .child(pages::send::code_overlay())
        .child(overlay_sheet())
        .child(when(needs_local_network_intro, local_network_intro))
        // A device or a browser asking to send: above any sheet a page has
        // open (sharing with a browser on the network takes its uploads'
        // requests while its sheet shows), so Accept is always the user's.
        .child(pages::transfer::request_overlay())
        .child(toast_stack())
        .child(pages::close::banner())
        .child(when(nothing_over_the_page, escape_goes_back))
}

/// The overlay while files are dragged over the window.
fn drop_hint() -> impl IntoElement {
    view()
        .test_id("drop-hint")
        .absolute()
        .top(px(space::L))
        .left(px(space::L))
        .right(px(space::L))
        .bottom(px(space::L))
        .rounded(px(ui::radius::xxl()))
        // See-through, so frosted (the Design Guides, "Transparency and
        // materials"): the page under it blurs instead of showing sharp
        // behind "Drop to send".
        .bg(move || theme().card.opacity(0.92))
        .backdrop_blur(20.0)
        .shadow_xl()
        .edge()
        .items_center()
        .justify_center()
        .gap(px(space::M))
        .pointer_events(PointerEvents::None)
        .child(ui::art(ui::Art::Drop, 180.0))
        .child(ui::strong("Drop to send"))
}

/// Whether the page is all there is: no request's sheet, dialog or toast
/// over it.
fn nothing_over_the_page() -> bool {
    engine::requests().with(|engine::Requests(requests)| requests.is_empty())
        && sheet().with(|s| *s == Sheet::None)
        && !pages::send::code_showing()
        && !pages::webshare::showing()
        && !pages::receive::take_sheet().get().0
        && !pages::mine::showing()
        && crate::state::toasts_showing().get().0 == 0
        && !pages::close::showing()
}

/// Escape and ← go back, → goes forward again, while nothing is over the
/// page; the platform's own keys too (Cmd+[ and Cmd+] on Apple's, Alt+←
/// and Alt+→ elsewhere, as browsers and file managers take them). The
/// keys have one owner: these bindings exist only then, so the request's
/// sheet, a dialog or the toasts (newest first) take them while they show,
/// and a focused text field keeps its arrows (NSH's default `when`).
fn escape_goes_back() -> impl IntoElement {
    let apple = apple_keys();
    let (back, ahead) = if apple {
        ("mod+[", "mod+]")
    } else {
        ("alt+left", "alt+right")
    };
    for key in ["escape", "left", back] {
        on_key(key, |_| pop());
    }
    for key in ["right", ahead] {
        on_key(key, |_| {
            crate::state::forward();
        });
    }
    view().absolute().size(px(0.0)).accessible(false)
}

/// Whether to say why DexDrop uses the local network before the system asks
/// (FR-004): on iOS and macOS, once, after the engine has started.
fn needs_local_network_intro() -> bool {
    matches!(nsh_core::element::os().name(), "ios" | "macos")
        && engine::status().with(|engine::EngineStatus(status)| {
            engine::offline().with(|engine::Offline(offline)| {
                engine::settings().with(|engine::SettingsState(settings)| {
                    status.is_some() && offline.is_none() && !settings.local_network_explained
                })
            })
        })
}

/// One screen: what DexDrop does on the network, and that the system will
/// ask. Continue starts discovery, which brings the system's prompt.
fn local_network_intro() -> impl IntoElement {
    ui::cover(
        "Find your devices",
        view()
            .items_center()
            .gap(px(space::L))
            .child(ui::art(ui::Art::Devices, 240.0))
            .child(ui::title("Find your devices").text_center().w_full())
            .child(
                ui::muted(
                    "DexDrop finds your devices nearby, on this Wi‑Fi or by Bluetooth, and sends \
                     files straight to them. Allow access to your local network and Bluetooth \
                     when asked.",
                )
                .text_center()
                .w_full(),
            )
            .child(
                ui::btn_then("Continue", Icon::ArrowRight, Variant::Primary)
                    .test_id("local-network-continue")
                    .self_stretch()
                    .on_press(|| bridge::send(Command::LocalNetworkExplained)),
            ),
    )
}

/// Requests waiting for an answer and transfers running.
fn activity() -> usize {
    engine::requests().with(|engine::Requests(requests)| {
        engine::transfers().with(|engine::Transfers(transfers)| {
            requests.len()
                + transfers
                    .iter()
                    .filter(|t| !t.state.is_finished() && t.state != TransferState::Requested)
                    .count()
        })
    })
}

// ---------------------------------------------------------------- pages

/// The tabs' stacks, each made the first time its tab shows and kept,
/// invisible, while another shows: coming back to a tab
/// rebuilds nothing, as native tab bars keep their tabs (NSH's
/// performance guide: a tap changes a handful of mount items). Android's
/// back button and gesture act on the shown stack only.
fn tab_stacks() -> impl IntoElement {
    let visited = signal(vec![tab()]);
    effect(move || {
        let now = tab();
        if !visited.with_untracked(|v| v.contains(&now)) {
            visited.update(|v| v.push(now));
        }
    });
    view().flex_1().children(Tab::ALL.map(|t| {
        // Laid out on top of each other and made invisible rather than
        // taken out of the layout. docs/navigation hides inactive tabs with
        // `display: none`; measured here (tests/perf.rs) that empties their
        // lists, and showing History again rebuilt ~500 mount items against
        // under 10. An invisible stack is hidden to each platform's own
        // check (NSH's `shown_in_layout` exists for the zero-size stacks
        // that check misses), so back still goes back in the tab that shows.
        view()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .style_when(move || tab() != t, |s| s.invisible())
            .child(when(
                move || visited.with(|v| v.contains(&t)),
                move || tab_stack(t),
            ))
    }))
}

/// One tab's pages. History on a wide window: its list and a transfer's
/// details side by side, NSH's split view (a `UISplitViewController` on
/// iPadOS, resizable columns elsewhere; ADR-023).
fn tab_stack(t: Tab) -> AnyElement {
    if t == Tab::History {
        return when(crate::state::history_split, history_split)
            .otherwise(move || tab_pages(t))
            .into_element();
    }
    tab_pages(t).into_element()
}

/// History's list beside the details of the transfer chosen in it (or a
/// line saying to choose one).
fn history_split() -> impl IntoElement {
    let shown = move || crate::state::past_shown().with(|s| s.0.clone());
    nsh_base::split_view()
        .flex_1()
        .test_id("history-split")
        .sidebar(tab_pages(Tab::History))
        .detail(nav_stack().flex_1().child(each(
            move || vec![shown()],
            |id: &Option<String>| format!("{id:?}"),
            move |id, _| {
                let fixed: pages::Title = std::rc::Rc::new(|| "Details".into());
                let content = match id.get_untracked() {
                    Some(id) => pages::history::past_page(id).into_element(),
                    None => view()
                        .test_id("history-choose")
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p(px(space::XL))
                        .child(ui::empty(
                            ui::Art::History,
                            "Choose a transfer to see its details.",
                        ))
                        .into_element(),
                };
                page(fixed, true, false, content)
            },
        )))
}

/// One tab's native navigation stack.
fn tab_pages(t: Tab) -> impl IntoElement {
    nav_stack().flex_1().child(each(
        move || stack(t),
        |route: &Route| format!("{route:?}"),
        move |route, index| {
            let route = route.get_untracked();
            let root = route == Route::Root;
            let (title, content) = pages::page(t, route.clone());
            let screen = page(title, root, t == Tab::Share && root, content);
            // iOS: the page's actions as UIKit's own bar buttons (ADR-023).
            let screen = if nsh_core::element::os() == nsh_core::platform::Os::Ios {
                screen.header_right_items(move || pages::header_items(t, &route))
            } else {
                screen
            };
            let screen = screen
                // The user went back natively (swipe, back button).
                .on_dismiss(move || truncate(t, index.get_untracked()));
            // A page pushed on a phone has the whole height: the system's
            // tab bar leaves with the push and comes back with the pop
            // (UIKit's `hidesBottomBarWhenPushed`, NSH's on Android; the
            // tab roots keep it). Desktops keep their own bar.
            if root || !ui::mobile() {
                screen
            } else {
                screen.hides_bottom_bar_when_pushed(true)
            }
        },
    ))
}

/// A page: the system's header on phones (a large title at a tab's root
/// on iOS), the app's own on desktops and the web. Home's header is the
/// app's icon and name, centered.
fn page(title: pages::Title, root: bool, home: bool, content: AnyElement) -> NavPage {
    let t = title.clone();
    let ios = nsh_core::element::os() == nsh_core::platform::Os::Ios;
    let screen = nav_page()
        .title(move || t())
        // A tab's root has its title centered and bold (Home: the app's
        // icon and name), in the system's standard header (iOS's large
        // title cannot be centered). Android: a standard header in the
        // theme's colours.
        .header_large_title(false);
    let screen = if root && ui::mobile() {
        screen.header_title(centered_title(title.clone(), home))
    } else {
        screen
    };
    screen
        .header_style_with(move |s| {
            if ios {
                s
            } else {
                s.bg(move || theme().background)
                    .text_color(move || theme().foreground)
                    .tint_color(move || theme().primary)
            }
        })
        // (Phones show the system's header, a root's title its title view.)
        .header(desktop_header(title, root, home))
        .child(content)
}

/// A tab's title, bold and centered in the header; Home's is the app's icon
/// and name.
fn centered_title(title: pages::Title, home: bool) -> impl IntoElement {
    // Android's bar lays a title view out from its start (16 pt in), as
    // wide as its content: as wide as the window less that inset on both
    // sides, its content is centered on the window. (iOS centers it.)
    let android = os() == nsh_core::platform::Os::Android;
    let words = title.clone();
    view()
        .w_full()
        .style_when(move || android, |s| s.w(window().width - px(32.0)))
        .flex_row()
        .items_center()
        .justify_center()
        .role(AccessibilityRole::Header)
        .label(move || title().to_string())
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .test_id(if home { "brand" } else { "header-title" })
                .children(home.then(|| image(asset!("brand/icon.png")).size(px(28.0))))
                .child(
                    // A thin space at the end: Android cut "DexDrop" to
                    // "DexDro" (`ui::fit`).
                    text(move || ui::fit(&words()))
                        .text_size(px(ui::size::SECTION))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().foreground),
                ),
        )
}

/// The header desktops and the web draw: a back button and the title (a
/// tab's root: its title centered and bold, Home's the app's icon and name).
fn desktop_header(title: pages::Title, root: bool, home: bool) -> AnyElement {
    // A wide window names the app in its sidebar: Home has no header, so
    // the radar and the devices have the height.
    if home && !ui::mobile() {
        return when(wide, || view().h(px(space::M)))
            .otherwise(move || {
                view()
                    .bg(move || theme().background)
                    .px(px(space::XL))
                    .pt(px(space::XL))
                    .pb(px(space::S))
                    .child(centered_title(title.clone(), true))
            })
            .into_element();
    }
    if root && !ui::mobile() {
        return view()
            .bg(move || theme().background)
            .px(px(space::XL))
            .pt(px(space::XL))
            .pb(px(space::S))
            .child(centered_title(title, home))
            .into_element();
    }
    view()
        .bg(move || theme().background)
        .flex_row()
        .items_center()
        .gap(px(space::S))
        .px(px(space::XL))
        .pt(px(space::XL))
        .pb(px(space::S))
        .child(when(
            move || !root,
            || {
                ui::round_btn(Icon::ChevronRight, "Back", Variant::Secondary, 34.0)
                    .rotate(deg(180.0))
                    .on_press(pop)
            },
        ))
        .child(
            text(move || title())
                .text_size(px(if root {
                    ui::size::HEADLINE
                } else {
                    ui::size::TITLE
                }))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().foreground)
                .role(AccessibilityRole::Header),
        )
        .into_element()
}

// ---------------------------------------------------------------- phone

fn phone() -> impl IntoElement {
    view()
        .flex_1()
        // A narrow window on a desktop: its own title bar, the app's name in
        // it.
        .child(ui::window_bar(
            "narrow-bar",
            text("DexDrop")
                .flex_1()
                .text_center()
                .text_size(px(ui::size::SMALL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().muted_foreground),
        ))
        .child(tab_stacks())
        .child(if ui::drawn_tabs() {
            drawn_tab_bar().into_element()
        } else {
            native_tab_bar().into_element()
        })
}

/// The tabs the app draws in its own colors, in a narrow window on a
/// desktop or the web (phones show the system's): on the card color, a
/// hairline above it; the chosen tab in the primary color; History counts
/// what waits.
fn drawn_tab_bar() -> impl IntoElement {
    view()
        .test_id("tab-bar")
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(ui::drawn_tab_bar_height()))
        .flex_row()
        .bg(move || theme().card)
        // A hairline between the page and the bar.
        .border_t(px(1.0))
        .border_color(move || theme().border)
        .children(Tab::ALL.map(|t| {
            let active = move || tab() == t;
            let color = move || {
                if active() {
                    theme().primary
                } else {
                    theme().muted_foreground
                }
            };
            ui::pressable()
                .selected(active)
                .role(AccessibilityRole::Tab)
                .accessibility_label(t.title())
                .on_press(move || set_tab(t))
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(2.0))
                .hover(move |s| s.bg(move || theme().muted.opacity(0.4)))
                .active(|s| s.scale(ui::pressed(ui::motion::PRESS_ICON)))
                .child(
                    view()
                        .w(px(40.0))
                        .h(px(24.0))
                        .rounded(px(ui::radius::FULL))
                        .items_center()
                        .justify_center()
                        .child(ui::icon(sidebar_icon(t), 22.0, color))
                        .child(when(
                            move || t == Tab::History && activity() > 0,
                            || {
                                view()
                                    .absolute()
                                    .top(px(-2.0))
                                    .right(px(6.0))
                                    .min_w(px(16.0))
                                    .h(px(16.0))
                                    .px(px(4.0))
                                    .rounded(px(ui::radius::FULL))
                                    .items_center()
                                    .justify_center()
                                    .bg(move || theme().destructive)
                                    .child(
                                        text(move || activity().to_string())
                                            .text_size(px(ui::size::CAPTION))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ui::on_color),
                                    )
                            },
                        )),
                )
                .child(
                    text(t.title())
                        .w_full()
                        .text_center()
                        .text_size(px(ui::size::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color),
                )
        }))
}

/// The system's tab bar on phones: `UITabBar` on iOS (Liquid Glass on iOS
/// 26), Material 3 Expressive's navigation bar on Android. On Android NSH
/// 0.9 paints it in the theme's `background`, the pages' own, changing with
/// light and dark (DexDrop painted it itself before); iOS keeps the
/// system's material. A touch on its items is the bar's (NSH 0.8.1, #4056).
fn native_tab_bar() -> impl IntoElement {
    tab_bar()
        .items(move || {
            let n = activity();
            Tab::ALL
                .map(|t| {
                    let (icon, selected) = tab_icons(t);
                    let item = TabBarItem::new(t.title()).icon(icon);
                    let item = match selected {
                        Some(selected) => item.selected_icon(selected),
                        None => item,
                    };
                    if t == Tab::History && n > 0 {
                        item.badge(n.to_string())
                    } else {
                        item
                    }
                })
                .to_vec()
        })
        .selected_index(move || Tab::ALL.iter().position(|t| *t == tab()).unwrap_or(0) as u32)
        .on_change(|index: &u32| {
            if let Some(t) = Tab::ALL.get(*index as usize) {
                set_tab(*t);
            }
        })
        .test_id("native-tab-bar")
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
}

/// A tab's icon and its icon while selected. iOS: SF Symbols, the filled
/// form while selected, as the system's own apps show them. Android: the
/// app's own icons (`assets/icons`, the family every other screen uses),
/// which the bar tints through their alpha, one form in both states:
/// Material's indicator behind the selected one marks it.
fn tab_icons(t: Tab) -> (TabIcon, Option<TabIcon>) {
    if os().name() == "ios" {
        let (icon, filled) = match t {
            Tab::Share => ("paperplane", "paperplane.fill"),
            Tab::History => ("clock", "clock.fill"),
            Tab::Settings => ("gearshape", "gearshape.fill"),
        };
        return (TabIcon::symbol(icon), Some(TabIcon::symbol(filled)));
    }
    let svg = match t {
        Tab::Share => include_str!("../assets/icons/paperplane.svg"),
        Tab::History => include_str!("../assets/icons/clock.svg"),
        Tab::Settings => include_str!("../assets/icons/gear.svg"),
    };
    (TabIcon::svg(svg), None)
}

// ---------------------------------------------------------------- desktop

fn desktop() -> impl IntoElement {
    view().flex_1().flex_row().child(sidebar()).child(
        view()
            .test_id("pages")
            .flex_1()
            // The window's own title bar over the pages (Windows' and
            // GTK's controls sit at its right).
            .child(ui::window_bar("page-bar", view()))
            .child(tab_stacks()),
    )
}

fn sidebar() -> impl IntoElement {
    view()
        .test_id("sidebar")
        .w(px(220.0))
        .bg(move || theme().sidebar)
        // The window's own title bar runs over the sidebar too (macOS's
        // traffic lights sit in it).
        .child(ui::window_bar("sidebar-bar", view()))
        .child(sidebar_content())
}

fn sidebar_content() -> impl IntoElement {
    view()
        .flex_1()
        .p(px(space::M))
        .pt(px(if ui::own_title_bar() {
            space::S
        } else {
            space::XL
        }))
        .gap(px(space::XS))
        .child(
            view()
                .test_id("sidebar-brand")
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .px(px(space::S))
                .pb(px(space::L))
                .role(AccessibilityRole::Header)
                .label("DexDrop")
                .child(image(asset!("brand/icon.png")).size(px(30.0)))
                .child(
                    text("DexDrop")
                        .text_size(px(ui::size::SECTION))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().foreground),
                ),
        )
        // The tabs under one selection that slides to the chosen one.
        .child(
            view()
                .gap(px(NAV_GAP))
                .child(
                    ui::sliding_selection(
                        || Tab::ALL.iter().position(|t| *t == tab()).unwrap_or(0),
                        || NAV_ITEM + NAV_GAP,
                        true,
                    )
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(NAV_ITEM))
                    .rounded(px(ui::radius::md()))
                    .bg(move || theme().primary.opacity(0.12)),
                )
                .children(Tab::ALL.map(nav_item)),
        )
        .child(view().flex_1())
        .child(device_chip())
}

fn sidebar_icon(t: Tab) -> Icon {
    match t {
        Tab::Share => Icon::Paperplane,
        Tab::History => Icon::Clock,
        Tab::Settings => Icon::Gear,
    }
}

/// A sidebar item's height, and the room between items.
const NAV_ITEM: f32 = 40.0;
const NAV_GAP: f32 = space::XS;

fn nav_item(t: Tab) -> impl IntoElement {
    let active = move || tab() == t;
    let color = move || {
        if active() {
            theme().primary
        } else {
            theme().muted_foreground
        }
    };
    ui::pressable()
        .selected(active)
        .role(AccessibilityRole::Tab)
        .accessibility_label(t.title())
        .on_press(move || set_tab(t))
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .h(px(NAV_ITEM))
        .px(px(space::M))
        .rounded(px(ui::radius::md()))
        .hover(move |s| s.bg(move || theme().primary.opacity(0.08)))
        .active(move |s| s.bg(move || theme().primary.opacity(0.16)))
        .child(ui::icon(sidebar_icon(t), 20.0, color))
        .child(
            text(t.title())
                .flex_1()
                .text_size(px(ui::size::BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if active() {
                        theme().primary
                    } else {
                        theme().foreground
                    }
                }),
        )
        .child(when(
            move || t == Tab::History && activity() > 0,
            move || ui::pill(move || activity().to_string(), || Tone::Accent),
        ))
}

/// This device, visible or not, at the foot of the sidebar.
fn device_chip() -> impl IntoElement {
    let name = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.device_name.clone())
                .unwrap_or_default()
        })
    };
    let platform = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.platform.clone())
                .unwrap_or_default()
        })
    };
    let visible = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            engine::offline().with(|engine::Offline(offline)| {
                status.as_ref().is_some_and(|s| s.visible) && offline.is_none()
            })
        })
    };
    ui::pressable()
        .accessibility_label(move || {
            Some(SharedString::from(format!(
                "This device, {}: {}",
                name(),
                if visible() { "visible" } else { "hidden" }
            )))
        })
        .on_press(|| set_tab(Tab::Settings))
        .flex_row()
        .items_center()
        .gap(px(space::S))
        .p(px(space::S))
        .rounded(px(ui::radius::md()))
        .hover(move |s| s.bg(move || theme().primary.opacity(0.08)))
        .child(ui::avatar(name, platform, crate::state::my_avatar, 34.0))
        .child(
            view()
                .flex_1()
                .child(
                    ui::strong(name)
                        .text_size(px(ui::size::SMALL))
                        .number_of_lines(1),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(ui::dot(move || {
                            if visible() {
                                Tone::Success
                            } else {
                                Tone::Neutral
                            }
                        }))
                        .child(
                            muted(move || {
                                if visible() {
                                    "Visible".to_owned()
                                } else {
                                    "Hidden".to_owned()
                                }
                            })
                            .text_size(px(ui::size::CAPTION)),
                        ),
                ),
        )
}

// ---------------------------------------------------------------- overlays

fn sheet_title(s: &Sheet) -> &'static str {
    match s {
        Sheet::None => "",
        Sheet::Diagnostics(_) => "Diagnostics",
    }
}

/// A centered dialog for the rare things that need one; Escape, back and
/// a press around it close it.
fn overlay_sheet() -> impl IntoElement {
    let open = move || sheet().with(|s| *s != Sheet::None);
    when(open, move || {
        ui::dialog(
            sheet().with_untracked(sheet_title),
            Some(|| sheet().set(Sheet::None)),
            view()
                .gap(px(space::L))
                .child(ui::title(move || sheet().with(sheet_title)))
                .child(dynamic(move || match sheet().get() {
                    Sheet::Diagnostics(report) => diagnostics(report).into_element(),
                    Sheet::None => view().into_element(),
                })),
        )
    })
}

fn diagnostics(report: String) -> impl IntoElement {
    let copy = report.clone();
    view()
        .gap(px(space::M))
        .child(
            scroll().max_h(px(280.0)).child(
                text(report)
                    .text_size(px(ui::size::CAPTION))
                    .font_family(move || {
                        theme()
                            .font_mono
                            .clone()
                            .unwrap_or_else(|| "monospace".into())
                    })
                    .selectable(true)
                    .text_color(move || theme().foreground),
            ),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap(px(space::S))
                .child(
                    ui::icon_btn(Icon::Copy, "Copy", Variant::Secondary).on_press(move || {
                        crate::state::copy(copy.clone(), "Diagnostics copied.");
                    }),
                )
                .child(
                    ui::icon_btn(Icon::Check, "Close", Variant::Primary)
                        .on_press(|| sheet().set(Sheet::None)),
                ),
        )
}

/// Notices drop in at the top, where they never cover a sheet's buttons,
/// the tab bar or the controls at the bottom of a page.
/// The toasts, as NSH recommends (https://nsh.dev/elements/toast.md): a
/// `ToastManager` owns their lifecycle (enter, timeout, exit; paused while
/// the stack is expanded under the pointer or a finger), a `ToastStack`
/// lays the newest three out, each a `Toast` (the alert role, read by
/// screen readers as it shows, swiped away), in an overlay at the edge
/// inside the safe area: the top on phones (clear of the tab bar and of
/// Send and Receive), the bottom right on computers. Escape and Android's
/// back dismiss the newest while there are any.
pub(crate) fn toast_stack() -> impl IntoElement {
    use crate::state::ToastAction;
    use nsh_base::{
        Anchor, SwipeDirection, ToastManager, ToastMotion, ToastOptions, ToastStackState,
        ToastTransitionStatus, toast, toast_stack,
    };
    use nsh_core::time::now;
    type Value = (NoticeKind, String, Option<ToastAction>);
    type Item = (u64, Value, ToastTransitionStatus);

    let manager = stored(ToastManager::<u64, Value>::new(ToastMotion::sonner()));
    let shown = signal(Vec::<Item>::new());
    let state = ToastStackState::new();
    let sync = move || {
        let visible: Vec<Item> =
            manager.with(|m| m.visible(3).map(|(id, t, s)| (*id, t.clone(), s)).collect());
        let showing = visible
            .iter()
            .filter(|(.., s)| *s != ToastTransitionStatus::Ending)
            .count();
        shown.set(visible);
        crate::state::toasts_showing().set(crate::state::ToastsShowing(showing));
    };
    // What `state::toast` asked for enters the manager.
    effect(move || {
        let asked = toasts().with(|t| t.items.clone());
        if asked.is_empty() {
            return;
        }
        toasts().update(|t| t.items.clear());
        manager.with(|m| {
            for (id, kind, text, action) in asked {
                // "Received …" takes the place of its "Receiving …".
                let old: Vec<u64> = m
                    .iter()
                    .filter(|(_, (_, t, _), s)| {
                        *s != ToastTransitionStatus::Ending && crate::state::supersedes(&text, t)
                    })
                    .map(|(i, ..)| *i)
                    .collect();
                for o in old {
                    m.dismiss(&o, now());
                }
                // A button needs time to be reached.
                let timeout = match kind {
                    _ if action.is_some() => 8,
                    NoticeKind::Error => 8,
                    _ => 4,
                };
                m.push(
                    id,
                    (kind, text, action),
                    ToastOptions::timeout(Some(std::time::Duration::from_secs(timeout))),
                    now(),
                );
            }
        });
        sync();
    });
    // The lifecycle moves on while toasts are mounted, paused while the
    // stack is expanded: a clock that runs only while there are toasts (it
    // is made with the first and goes with the last).
    let ticking = computed(move || shown.with(|v| !v.is_empty()));
    let clock = move || {
        set_interval(std::time::Duration::from_millis(50), move || {
            if manager.with(|m| !m.is_empty() && m.advance(now(), state.is_expanded()).changed) {
                sync();
            }
        });
        view().absolute().size(px(0.0)).accessible(false)
    };
    // Per the device, not the OS (a phone's browser too): on phones and
    // tablets a capsule across the width above the tab bar, rising in and
    // swiped down; on desktops a card in the bottom corner, swiped
    // sideways (the Design Guides' table of components per device).
    let phone = !nsh_core::element::is_desktop();
    let (anchor, swipe) = if phone {
        (Anchor::BottomCenter, SwipeDirection::Down)
    } else {
        (Anchor::BottomRight, SwipeDirection::Right)
    };
    let edge = move || {
        if phone {
            px(ui::floating_bottom() + space::S)
        } else {
            px(space::XL)
        }
    };
    let placed = overlay().absolute().pointer_events(PointerEvents::BoxNone);
    let placed = if phone {
        placed
            .bottom(edge)
            .left(px(space::L))
            .right(px(space::L))
            .items_center()
    } else {
        placed
            .bottom(edge)
            .right(px(space::XL))
            .w(px(360.0))
            .items_end()
    };
    placed.child(when(move || ticking.get(), clock)).child(
        toast_stack()
            .placement(anchor)
            .state(state)
            .on_cancel(move || {
                let newest = manager.with(|m| {
                    m.iter()
                        .rev()
                        .find(|(.., s)| *s != ToastTransitionStatus::Ending)
                        .map(|(id, ..)| *id)
                });
                if let Some(id) = newest {
                    manager.with(|m| m.dismiss(&id, now()));
                    sync();
                }
            })
            // Phones: the width between the margins, at most 440 pt.
            .w_full()
            .max_w(px(if phone { 440.0 } else { 360.0 }))
            .child(each(
                shown,
                |(id, ..): &Item| *id,
                move |item, _| {
                    let kind = item.with_untracked(|i| i.1.0);
                    let link = item.with_untracked(|i| i.1.2.is_some());
                    let (i, tone) = match kind {
                        _ if link => (Icon::Link, Tone::Neutral),
                        NoticeKind::Error => (Icon::Alert, Tone::Danger),
                        NoticeKind::Success => (Icon::Check, Tone::Success),
                        NoticeKind::Info => (Icon::Info, Tone::Neutral),
                    };
                    let dismiss = move || {
                        manager.with(|m| m.dismiss(&item.get_untracked().0, now()));
                        sync();
                    };
                    let action = item.with_untracked(|i| i.1.2.clone()).map(|a| match a {
                        ToastAction::OpenLink(url) => {
                            let tip = format!("Open {}", link_host(&url));
                            ui::small_btn("Open", Variant::Secondary)
                                .test_id("toast-open")
                                .accessibility_label("Open link")
                                .tooltip(ui::tooltip(tip))
                                .on_press(move || {
                                    open_link(url.clone());
                                    dismiss();
                                })
                        }
                    });
                    let shown = toast()
                        .transition_status(move || item.get().2)
                        .accessibility_label(move || Some(SharedString::from(item.get().1.1)))
                        .swipe_direction(Some(swipe))
                        .on_dismiss_request(dismiss)
                        .flex_row()
                        .items_center()
                        .gap(px(space::S))
                        .px(px(space::L))
                        .py(px(space::M))
                        .rounded(px(ui::radius::lg()))
                        .bg(move || theme().popover)
                        .shadow_lg()
                        .edge()
                        .transition_all()
                        .duration(ui::motion::FAST)
                        .starting_class(if phone {
                            "opacity-0 -translate-y-4"
                        } else {
                            "opacity-0 translate-y-4"
                        })
                        .ending_class("opacity-0 scale-95")
                        .child(ui::icon(i, 18.0, move || ui::tone_color(tone)))
                        .child(
                            ui::body(move || item.with(|i| i.1.1.clone()))
                                .flex_1()
                                .text_size(px(ui::size::SMALL))
                                .font_weight(FontWeight::MEDIUM),
                        );
                    match action {
                        Some(button) => shown.child(button),
                        None => shown,
                    }
                },
            )),
    )
}

/// Opens a link outside the app; says so if nothing could.
fn open_link(url: String) {
    let opened = open_url(url);
    spawn(async move {
        if !opened.await {
            crate::state::toast(NoticeKind::Error, "Could not open the link.");
        }
    });
}

/// Where a link goes, for its button's tooltip: a web address's host
/// (`github.com`), else the link without its scheme (an email address, a
/// phone number).
pub(crate) fn link_host(url: &str) -> &str {
    match url.split_once("://") {
        Some((_, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
            host.rsplit('@').next().unwrap_or(host)
        }
        None => url.split_once(':').map_or(url, |(_, rest)| rest),
    }
}
