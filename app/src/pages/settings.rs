//! Settings: this device, receiving, trusted devices, privacy (FR-070 –
//! FR-075), in grouped rows with the platform's own switches.

use dexdrop_core::{
    api::{Command, NoticeKind, RadioState},
    store::TrustedPeer,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::state::engine;
use crate::{
    bridge,
    pages::body,
    state::{Route, desktop_platform, platform_label, push, toast},
    ui::{self, Icon, Variant, muted, space},
};

fn settings() -> dexdrop_core::store::Settings {
    engine::settings().with(|engine::SettingsState(settings)| settings.clone())
}

/// Changes a setting here at once (the switch moves with the finger), then
/// asks the engine to save it; the engine's answer replaces it.
fn set(change: impl FnOnce(&mut dexdrop_core::store::Settings), command: Command) {
    engine::settings().update(|engine::SettingsState(s)| change(s));
    bridge::send(command);
}

fn g(i: Icon) -> View {
    ui::glyph(i, 30.0)
}

pub fn page() -> impl IntoElement {
    body(
        view()
            .gap(px(space::XL))
            .child(device())
            .child(receiving())
            .child(internet())
            .child(super::mine::settings_section())
            .child(universal_clipboard())
            .child(trust())
            .child(when(desktop_platform, menu_bar))
            .child(when(|| os() == nsh_core::platform::Os::Android, background))
            .child(privacy())
            .child(
                muted(format!("DexDrop {}", env!("CARGO_PKG_VERSION")))
                    .self_center()
                    .text_size(px(ui::size::CAPTION)),
            ),
    )
}

/// This device: its avatar and name, renamed in place.
fn device() -> impl IntoElement {
    let draft = signal(String::new());
    let editing = signal(false);
    let save = move || {
        let name = draft.get_untracked();
        if name.trim().is_empty() {
            toast(NoticeKind::Error, "The name can't be empty.");
            return;
        }
        bridge::send(Command::SetDeviceName(name));
        editing.set(false);
    };
    let name = move || settings().device_name;
    let platform = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.platform.clone())
                .unwrap_or_default()
        })
    };
    ui::tile()
        .items_center()
        .gap(px(space::M))
        .py(px(space::XL))
        .child(
            ui::pressable()
                .accessibility_label("Change avatar")
                .test_id("change-avatar")
                .on_press(|| push(Route::Avatar))
                .active(|s| s.scale(ui::pressed(ui::motion::PRESS_ICON)))
                .child(ui::avatar(name, platform, crate::state::my_avatar, 80.0))
                .child(
                    view()
                        .absolute()
                        .top(px(-4.0))
                        .right(px(-4.0))
                        .child(ui::badge_disc(
                            28.0,
                            ui::icon(Icon::Pencil, 16.0, move || theme().foreground),
                        )),
                ),
        )
        .child(
            when(
                move || editing.get(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::S))
                        .child(
                            ui::field("Device name", ui::FieldSize::Regular)
                                .value(move || draft.get())
                                .on_change(move |v: &str| draft.set(v.to_owned()))
                                .on_submit(move |_: &str| save())
                                .placeholder("Device name")
                                // A name, not words: no corrections.
                                .auto_correct(false)
                                .w(px(220.0)),
                        )
                        .child(ui::icon_btn(Icon::Check, "Save", Variant::Primary).on_press(save))
                },
            )
            .otherwise(move || {
                ui::pressable()
                    .accessibility_label("Rename")
                    .test_id("rename")
                    .on_press(move || {
                        draft.set(settings().device_name);
                        editing.set(true);
                    })
                    .self_stretch()
                    .flex_row()
                    .items_center()
                    .gap(px(space::S))
                    .min_h(px(ui::hit()))
                    .hover(|s| s.opacity(0.92))
                    .active(|s| s.scale(ui::pressed(ui::motion::PRESS)))
                    // The name centered with the room of the row (not cut
                    // short where the system font is wider than measured),
                    // the pencil after it balanced by a space before.
                    .child(view().size(px(18.0)))
                    .child(ui::title(name).flex_1().text_center().number_of_lines(2))
                    .child(ui::icon(Icon::Pencil, 18.0, move || theme().primary))
            }),
        )
        .child(
            muted(move || {
                engine::status().with(|engine::EngineStatus(status)| {
                    status
                        .as_ref()
                        .map(|s| format!("{} · {}", platform_label(&s.platform), s.fingerprint))
                        .unwrap_or_default()
                })
            })
            .w_full()
            .text_center(),
        )
}

/// Where received files go now: the folder chosen in Settings, else the
/// platform's default (the system's Downloads).
fn save_dir() -> Option<std::path::PathBuf> {
    engine::settings()
        .with(|engine::SettingsState(settings)| settings.download_dir.clone())
        .or_else(default_dir)
}

/// Where received files go, as the user knows the place: "~/Downloads",
/// "Downloads" on Android, "Files › On My iPhone › DexDrop" on iOS
/// (FR-041, FR-042).
pub fn save_place() -> String {
    let custom =
        engine::settings().with(|engine::SettingsState(settings)| settings.download_dir.is_some());
    let dir = save_dir();
    match os().name() {
        "ios" if !custom => {
            let device = if idiom() == nsh_core::platform::Idiom::Pad {
                "iPad"
            } else {
                "iPhone"
            };
            format!("Files › On My {device} › DexDrop")
        }
        "android" if !custom => {
            if dir.as_deref() == Some(std::path::Path::new("/storage/emulated/0/Download")) {
                "Downloads".to_owned()
            } else {
                "DexDrop (app storage)".to_owned()
            }
        }
        _ => dir.map(|d| pretty_path(&d)).unwrap_or_default(),
    }
}

/// A folder as people read it: the home folder as "~" (macOS, Linux).
fn pretty_path(dir: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match home.as_deref().and_then(|h| dir.strip_prefix(h).ok()) {
        Some(rest) if os().name() != "windows" => {
            if rest.as_os_str().is_empty() {
                "~".to_owned()
            } else {
                format!("~/{}", rest.display())
            }
        }
        _ => dir.display().to_string(),
    }
}

/// What Bluetooth does, under "Visible to nearby devices" (ADR-018): so a
/// phone that finds no one says why (off, not allowed). Nothing where the
/// device has no radio.
fn radio_status() -> impl IntoElement {
    let line = move || engine::radio().with(|engine::Radio(state)| state.as_ref().map(radio_words));
    when(
        move || line().is_some(),
        move || {
            muted(move || line().unwrap_or_default())
                .test_id("bluetooth-status")
                .px(px(space::L))
                .pl(px(58.0))
                .pb(px(space::S))
                .text_size(px(ui::size::CAPTION))
        },
    )
}

/// The radio's state in the user's words.
pub fn radio_words(state: &RadioState) -> String {
    match state {
        RadioState::Looking => "Bluetooth: looking for devices nearby".into(),
        RadioState::Hidden => "Bluetooth: off while this device is hidden".into(),
        RadioState::Unavailable(why) => why.clone(),
    }
}

/// Where received files go, in a few words (FR-041, FR-073).
pub fn saves_to() -> String {
    format!("Saves to {}", save_place())
}

fn receiving() -> impl IntoElement {
    let custom = move || settings().download_dir.is_some();
    view()
        .gap(px(space::S))
        .child(ui::section("Receiving"))
        .child(
            ui::group()
                .child(ui::switch_row(
                    g(Icon::Eye),
                    "Visible to nearby devices",
                    move || settings().visible,
                    |on| set(|s| s.visible = on, Command::SetVisible(on)),
                ))
                .child(radio_status())
                .child(ui::separator(58.0))
                .child(
                    ui::switch_row(
                        g(Icon::Paperplane),
                        "Send to a device held close",
                        move || settings().close_send,
                        |on| set(|s| s.close_send = on, Command::SetCloseSend(on)),
                    )
                    .test_id("close-send-setting"),
                )
                .child(ui::separator(58.0))
                .child(ui::switch_row(
                    g(Icon::UserCheck),
                    "Auto-accept trusted devices",
                    move || settings().auto_accept_trusted,
                    |on| {
                        set(
                            |s| s.auto_accept_trusted = on,
                            Command::SetAutoAcceptTrusted(on),
                        )
                    },
                ))
                .child(ui::separator(58.0))
                // A chime for a request and for a finished transfer
                // (ADR-023).
                .child(
                    ui::switch_row(
                        g(Icon::Music),
                        "Sounds",
                        move || settings().sounds,
                        |on| set(|s| s.sounds = on, Command::SetSounds(on)),
                    )
                    .test_id("sounds"),
                )
                .child(ui::separator(58.0))
                // Where received files go: shown everywhere; chosen with
                // the system's folder dialog on computers (phones' pickers
                // choose files, not folders).
                .child(
                    when(desktop_platform, move || {
                        ui::nav_row(g(Icon::Folder), "Save to", save_place, choose_folder)
                            .test_id("save-to")
                    })
                    .otherwise(move || {
                        ui::row(g(Icon::Folder), "Save to", save_place, view()).test_id("save-to")
                    }),
                )
                .child(when(
                    move || desktop_platform() && custom(),
                    move || {
                        view().child(ui::separator(58.0)).child(
                            ui::nav_row(g(Icon::Refresh), "Use the Downloads folder", "", || {
                                bridge::send(Command::SetDownloadDir(None))
                            })
                            .test_id("save-to-downloads"),
                        )
                    },
                )),
        )
        .child(when(
            move || !desktop_platform(),
            || {
                muted(match os().name() {
                    "ios" => "Find them in the Files app, or share them from DexDrop.",
                    _ => "Find them in your phone's Downloads, or share them from DexDrop.",
                })
                .px(px(space::L))
                .text_size(px(ui::size::CAPTION))
            },
        ))
}

/// Computers: the system's folder dialog chooses where files go.
fn choose_folder() {
    let picked = file_dialog().button_label("Use this folder").open_folder();
    spawn(async move {
        if let Ok(Some(dir)) = picked.await {
            bridge::send(Command::SetDownloadDir(Some(dir)));
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn default_dir() -> Option<std::path::PathBuf> {
    Some(bridge::default_download_dir())
}

#[cfg(target_arch = "wasm32")]
fn default_dir() -> Option<std::path::PathBuf> {
    None
}

/// Transfers over the internet (Phase 6): on by default; a relay is said
/// when one carries a transfer.
fn internet() -> impl IntoElement {
    view()
        .gap(px(space::S))
        .child(ui::section("Internet"))
        .child(ui::group().child(ui::switch_row(
            g(Icon::Globe),
            "Send over the internet",
            move || settings().internet,
            |on| {
                #[cfg(not(target_arch = "wasm32"))]
                bridge::set_internet(on);
                #[cfg(target_arch = "wasm32")]
                let _ = on;
            },
        )))
        .child(
            muted(
                "Devices you exchanged files with, and links you share, work from any network. \
                 Without a direct path, encrypted data passes through a relay that cannot read it.",
            )
            .px(px(space::L))
            .text_size(px(ui::size::CAPTION)),
        )
}

/// Universal Clipboard (ADR-024): copy on one trusted device, paste on
/// another. Off until turned on (what is copied can be private); images
/// too where the clipboard carries them (not Android); which devices on
/// Trusted devices.
fn universal_clipboard() -> impl IntoElement {
    let android = os() == nsh_core::platform::Os::Android;
    let on = move || settings().clipboard.enabled;
    let footer = match os() {
        nsh_core::platform::Os::Android => {
            "Text you copy goes to your trusted devices, and theirs comes here: paste as usual. \
            Android lets DexDrop read the clipboard only while it is open, so what you copy \
            elsewhere goes when you open DexDrop."
        }
        nsh_core::platform::Os::Ios => {
            "What your trusted devices copy comes here: paste as usual. What you copy in other \
            apps goes with one tap on Home, as iOS asks before DexDrop reads it."
        }
        _ => {
            "Text and images you copy go to your trusted devices, and theirs come here: paste as \
            usual. Over Wi-Fi, Bluetooth for short text, or the internet; encrypted, and never \
            kept. Choose the devices in Trusted devices."
        }
    };
    view()
        .gap(px(space::S))
        .child(ui::section("Universal Clipboard"))
        .child(
            ui::group()
                .child(
                    ui::switch_row(
                        g(Icon::Copy),
                        "Copy here, paste there",
                        on,
                        move |enabled| {
                            let mut clipboard = settings().clipboard;
                            clipboard.enabled = enabled;
                            // Android's clipboard carries text only.
                            if android {
                                clipboard.images = false;
                            }
                            let saved = clipboard.clone();
                            set(|s| s.clipboard = saved, Command::SetClipboard(clipboard));
                        },
                    )
                    .test_id("clipboard"),
                )
                .child(when(
                    move || on() && !android,
                    || {
                        view().child(ui::separator(58.0)).child(
                            ui::switch_row(
                                g(Icon::Photo),
                                "Images too",
                                move || settings().clipboard.images,
                                |images| {
                                    let mut clipboard = settings().clipboard;
                                    clipboard.images = images;
                                    let saved = clipboard.clone();
                                    set(|s| s.clipboard = saved, Command::SetClipboard(clipboard));
                                },
                            )
                            .test_id("clipboard-images"),
                        )
                    },
                )),
        )
        .child(
            muted(footer)
                .px(px(space::L))
                .text_size(px(ui::size::CAPTION)),
        )
}

/// Computers: DexDrop's icon in the menu bar (macOS), the notification
/// area (Windows) or the panel (Linux); closing the window then leaves it
/// running there, receiving (`tray`).
fn menu_bar() -> impl IntoElement {
    let (label, place) = match os().name() {
        "macos" => ("Keep in the menu bar", "menu bar"),
        "windows" => ("Keep in the notification area", "notification area"),
        _ => ("Keep in the panel", "panel"),
    };
    view()
        .gap(px(space::S))
        .child(ui::section("This computer"))
        .child(
            ui::group()
                .child(
                    ui::switch_row(
                        g(Icon::Paperplane),
                        label,
                        move || settings().menu_bar,
                        |on| set(|s| s.menu_bar = on, Command::SetMenuBar(on)),
                    )
                    .test_id("menu-bar"),
                )
                .child(ui::separator(58.0))
                .child(open_at_login())
                .child(ui::separator(58.0))
                .child(shortcut()),
        )
        .child(
            muted(format!(
                "Closing the window leaves DexDrop receiving. Its icon in the {place} opens it again \
                 and shows what moves. Opened at login, it receives after a restart too."
            ))
            .px(px(space::L))
            .text_size(px(ui::size::CAPTION)),
        )
}

/// Computers: DexDrop opens when the user logs in (ADR-022), so it keeps
/// receiving after a restart. The system keeps the login item (the user
/// can remove it there): the switch reads it, when it shows and when the
/// app comes back to the front, rather than a setting of DexDrop's own.
fn open_at_login() -> impl IntoElement {
    use nsh_core::element::desktop::{launch_at_login, set_launch_at_login};
    let on = signal(false);
    let read = move || {
        spawn(async move { on.set(launch_at_login().await) });
    };
    read();
    effect(move || {
        if lifecycle() == nsh_core::platform::Lifecycle::Active {
            untracked(read);
        }
    });
    ui::switch_row(
        g(Icon::Monitor),
        "Open at login",
        move || on.get(),
        move |wanted| {
            on.set(wanted);
            spawn(async move {
                let set = set_launch_at_login(wanted).await;
                let now = launch_at_login().await;
                on.set(now);
                match set {
                    Err(err) => crate::state::toast(
                        NoticeKind::Error,
                        format!("DexDrop could not change its login item: {err}"),
                    ),
                    // macOS waits for the user to allow it.
                    Ok(()) if wanted && !now => crate::state::toast(
                        NoticeKind::Info,
                        "Allow DexDrop in System Settings \u{203a} General \u{203a} Login Items.",
                    ),
                    Ok(()) => {}
                }
            });
        },
    )
    .test_id("open-at-login")
}

/// Computers: the system-wide keystroke that opens DexDrop at Send
/// (ADR-022), or none; says so when another app holds it.
fn shortcut() -> impl IntoElement {
    let items: &'static [(&'static str, Option<&'static str>)] =
        Box::leak(Box::new(crate::hotkey::choices()));
    let chosen = move || {
        settings()
            .shortcut
            .and_then(|s| items.iter().find_map(|(_, k)| k.filter(|k| *k == s)))
    };
    let taken = move || crate::hotkey::registered().get().0 == Some(false);
    view()
        .test_id("shortcut")
        .gap(px(space::S))
        .px(px(space::L))
        .py(px(space::M))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(g(Icon::Keypad))
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(ui::body("Shortcut to send"))
                        .child(
                            muted(move || {
                                if taken() {
                                    "In use by another app: choose another"
                                } else {
                                    "Opens DexDrop at Send from any app"
                                }
                            })
                            .text_size(px(ui::size::CAPTION))
                            .text_color(move || {
                                if taken() {
                                    theme().destructive
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                        ),
                ),
        )
        .child(ui::segmented(
            items,
            chosen,
            |keys: Option<&'static str>| {
                let keys = keys.map(str::to_owned);
                set(
                    |s| s.shortcut = keys.clone(),
                    Command::SetShortcut(keys.clone()),
                )
            },
        ))
}

/// Android: DexDrop stays reachable while it is closed (docs/BACKGROUND.md):
/// a foreground service, with its notification, keeps it running and
/// receiving. Transfers that started keep going after the app closes
/// either way.
fn background() -> impl IntoElement {
    view()
        .gap(px(space::S))
        .child(ui::section("This phone"))
        .child(
            ui::group().child(
                ui::switch_row(
                    g(Icon::Receive),
                    "Receive when DexDrop is closed",
                    move || settings().background,
                    |on| set(|s| s.background = on, Command::SetBackground(on)),
                )
                .test_id("background-receive"),
            ),
        )
        .child(
            muted(
                "Nearby devices can send to this phone with DexDrop closed; a notification shows \
                 it is ready. Off, DexDrop receives only while it is open, and transfers under way \
                 still finish.",
            )
            .px(px(space::L))
            .text_size(px(ui::size::CAPTION)),
        )
}

fn trust() -> impl IntoElement {
    let count = move || {
        let n = engine::trusted().with(|engine::Trusted(trusted)| trusted.len());
        if n == 0 {
            "None".to_owned()
        } else {
            n.to_string()
        }
    };
    view()
        .gap(px(space::S))
        .child(ui::section("Devices"))
        .child(ui::group().child(ui::nav_row(
            g(Icon::Shield),
            "Trusted devices",
            count,
            || push(Route::Trusted),
        )))
}

fn privacy() -> impl IntoElement {
    let can_open = crate::device::can_open_settings();
    view()
        .gap(px(space::S))
        .child(ui::section("Privacy"))
        .child(
            ui::group()
                .child(ui::switch_row(
                    g(Icon::Clock),
                    "Keep transfer history",
                    move || settings().keep_history,
                    |on| set(|s| s.keep_history = on, Command::SetKeepHistory(on)),
                ))
                .child(ui::separator(58.0))
                .child(ui::nav_row(
                    g(Icon::Info),
                    "Export diagnostics",
                    "",
                    || bridge::send(Command::ExportDiagnostics),
                ))
                .child(ui::separator(58.0))
                .child(ui::nav_row(
                    g(Icon::Refresh),
                    "Reset device identity…",
                    "",
                    reset_identity,
                ))
                // Phones: the system's page for DexDrop, where a refused
                // permission comes back (FR-014).
                .child(when(
                    move || can_open.get(),
                    || {
                        view()
                            .child(ui::separator(58.0))
                            .child(
                                ui::nav_row(
                                    g(Icon::Gear),
                                    "System settings",
                                    "Permissions",
                                    crate::device::open_settings,
                                )
                                .test_id("system-settings"),
                            )
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .px(px(space::L))
                .child(ui::icon(Icon::Lock, 14.0, move || theme().muted_foreground))
                .child(
                    muted(
                        "Files go between your devices encrypted end to end; no server stores them. \
                         Your device name, trusted devices and history stay on this device.",
                    )
                    .flex_1()
                    .text_size(px(ui::size::CAPTION)),
                ),
        )
}

/// Asks, with the system's alert, before giving this device a new
/// identity (PRD 9.9).
fn reset_identity() {
    let busy = engine::transfers().with_untracked(|engine::Transfers(transfers)| {
        engine::requests().with_untracked(|engine::Requests(requests)| {
            transfers.iter().any(|t| !t.state.is_finished()) || !requests.is_empty()
        })
    });
    if busy {
        toast(
            NoticeKind::Error,
            "Finish or cancel the transfers in progress first.",
        );
        return;
    }
    ui::confirm(
        "Reset this device's identity?",
        "Other devices will see it as a new device and ask before trusting it again. Your name, trusted devices and files stay.",
        "Reset identity",
        || {
            #[cfg(not(target_arch = "wasm32"))]
            bridge::reset_identity();
        },
    );
}

// ---------------------------------------------------------------- trusted

pub fn trusted_page() -> impl IntoElement {
    let empty = move || engine::trusted().with(|engine::Trusted(trusted)| trusted.is_empty());
    body(
        when(empty, || {
            ui::empty(
                ui::Art::Trusted,
                "Devices you trust when accepting a transfer show up here.",
            )
        })
        .otherwise(|| {
            view()
                .gap(px(space::S))
                .child(ui::group().child({
                    let trusted = computed(move || {
                        engine::trusted().with(|engine::Trusted(trusted)| trusted.clone())
                    });
                    // Virtualized (NSH lists), in the page's scroll view.
                    list(
                        move || trusted.with(Vec::len),
                        move |at| {
                            dynamic(move || {
                                trusted
                                    .with(|t| t.get(at.index()).cloned())
                                    .map(|p| trusted_row(signal(p).read_only()))
                            })
                        },
                    )
                    .keys(move || trusted.with(|t| t.iter().map(|p| p.peer_id).collect::<Vec<_>>()))
                    .separator(|| ui::separator(16.0))
                    .estimated_item_size(px(120.0))
                    .viewport(ListViewport::Parent)
                }))
                .child(
                    muted(
                        "“Accept without asking” works while “Auto-accept trusted devices” is on. \
                     “Share clipboard” chooses the devices Universal Clipboard is on for.",
                    )
                    .px(px(space::L))
                    .text_size(px(ui::size::CAPTION)),
                )
        }),
    )
}

fn trusted_row(peer: ReadSignal<TrustedPeer>) -> impl IntoElement {
    let p = move || peer.get();
    let name = move || p().name;
    let platform = move || p().platform;
    view()
        .child(ui::row(
            ui::avatar(name, platform, move || p().avatar, 40.0),
            name,
            move || platform_label(&p().platform).to_owned(),
            ui::round_btn(
                Icon::Trash,
                format!("Forget {}", peer.with_untracked(|p| p.name.clone())),
                Variant::Destructive,
                34.0,
            )
            .on_press(move || {
                let peer = p();
                ui::confirm(
                    format!("Forget {}?", peer.name),
                    "It is no longer trusted: it asks before sending again.",
                    "Forget",
                    move || bridge::send(Command::ForgetPeer(peer.peer_id)),
                )
            }),
        ))
        .child(ui::switch_row(
            view().w(px(40.0)),
            "Accept without asking",
            move || p().auto_accept,
            move |on| {
                bridge::send(Command::SetPeerAutoAccept {
                    peer_id: peer.with_untracked(|p| p.peer_id),
                    auto_accept: on,
                })
            },
        ))
        // Universal Clipboard with this device (ADR-024), while it is on.
        .child(when(
            move || settings().clipboard.enabled,
            move || {
                ui::switch_row(
                    view().w(px(40.0)),
                    "Share clipboard",
                    move || p().clipboard,
                    move |on| {
                        bridge::send(Command::SetPeerClipboard {
                            peer_id: peer.with_untracked(|p| p.peer_id),
                            on,
                        })
                    },
                )
            },
        ))
}
