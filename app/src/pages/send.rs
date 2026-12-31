//! Sending: what to send (photos, videos, files, folders), then who to send
//! it to (a nearby device on the radar, or a code / invitation).

use std::path::PathBuf;

use dexdrop_core::{
    api::{Command, NoticeKind, PeerInfo, Target, TransferSnapshot, TransferState},
    format,
    protocol::TransferId,
    unix_now,
};
use nsh_base::theme;
use nsh_core::{element::Answer, prelude::*};

use crate::state::engine;
use crate::{
    bridge,
    pages::body,
    state::{
        Category, Picked, Route, Selection, desktop_platform, picked, platform_label, push,
        reset_to, selection, toast,
    },
    ui::{self, Icon, Variant, muted, space},
};

// ---------------------------------------------------------------- selection

/// What is being read while picked files are handed over and copied (on
/// phones the system hands over every byte first, which takes a while for
/// videos): shown instead of silence.
#[derive(Clone, Default, PartialEq)]
pub struct Loading(pub Option<String>);

pub fn loading() -> Signal<Loading> {
    global::<Loading>()
}

fn set_loading(what: Option<String>) {
    loading().set(Loading(what));
}

/// Runs `work` to its end whatever the screen does meanwhile: a task
/// started from a row (removing a file) or a page ends with them
/// otherwise, leaving the selection uncounted or the loading card up.
fn detached(work: impl std::future::Future<Output = ()> + 'static) {
    Owner::detached().run(|| {
        spawn(work);
    });
}

pub fn has_selection() -> bool {
    selection().with_untracked(|s| !s.paths.is_empty())
}

/// Sets the selection (added to what is there) and counts it.
pub fn select(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    selection().update(|s| {
        for p in paths {
            if !s.paths.contains(&p) {
                s.paths.push(p);
            }
        }
        s.summary = None;
    });
    recount();
}

/// Files the system hands DexDrop to send (`nsh.json` `fileTypes`): shared
/// to it from another app on Android (the share sheet), opened with it or
/// dropped on its icon on computers, "Open in" on iOS. They join the
/// selection, and Share shows them on Send, ready to pick a device. Files
/// that came before this listens (those that launched the app) come at
/// once.
pub fn take_opened_files() {
    detached(async {
        loop {
            let paths = next_open_files().await;
            if paths.is_empty() {
                continue;
            }
            select(paths);
            crate::state::open(crate::state::Tab::Share, Route::Send);
            // Handed to the app while its window is closed (the menu-bar
            // extra keeps it running): the window opens on them.
            crate::tray::show();
        }
    });
}

/// A second launch of the app (Windows and Linux, `nsh.json`
/// `singleInstance`) hands the running one its command line: the files on
/// it, resolved against where it was started, become the selection, as
/// files opened with the app do.
pub fn take_second_launches() {
    #[cfg(not(target_arch = "wasm32"))]
    detached(async {
        loop {
            let launch = next_second_instance().await;
            let cwd = PathBuf::from(&launch.cwd);
            let paths: Vec<PathBuf> = launch
                .args
                .iter()
                .filter(|a| !a.starts_with('-'))
                .map(|a| {
                    let p = PathBuf::from(a);
                    if p.is_absolute() { p } else { cwd.join(p) }
                })
                .filter(|p| p.exists())
                .collect();
            if paths.is_empty() {
                continue;
            }
            select(paths);
            crate::state::open(crate::state::Tab::Share, Route::Send);
            // Handed to the app while its window is closed (the menu-bar
            // extra keeps it running): the window opens on them.
            crate::tray::show();
        }
    });
}

/// Files named on the command line that launched DexDrop (Windows and
/// Linux): Explorer's "Send to" menu runs `DexDrop.exe <files>`, and a file
/// manager's "Open with" likewise. They become the selection, as on a
/// second launch.
pub fn take_launch_arguments() {
    // Once: the shell is built again each time the window reopens.
    static TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(os().name(), "windows" | "linux")
        && !TAKEN.swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        let paths = launch_paths(std::env::args().skip(1));
        if !paths.is_empty() {
            select(paths);
            crate::state::open(crate::state::Tab::Share, Route::Send);
        }
    }
}

/// The files among a launch's arguments: absolute paths that exist, what
/// Explorer's Send to and file managers pass. A command line with options
/// is not theirs (NSH's test host starts the app with options whose
/// values are paths, its data folder among them): nothing is taken.
pub fn launch_paths(args: impl Iterator<Item = String>) -> Vec<PathBuf> {
    let args: Vec<String> = args.collect();
    if args.iter().any(|a| a.starts_with('-')) {
        return Vec::new();
    }
    args.into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.exists())
        .collect()
}

/// Counts the selection and reads each new path's size, off the engine
/// thread (a selection of thousands is thousands of disk reads), then
/// updates it if it has not changed meanwhile.
fn recount() {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (all, known) = selection().with_untracked(|s| (s.paths.clone(), s.stats.clone()));
        let counting = blocking(move || {
            let stats: Vec<(PathBuf, (bool, u64))> = all
                .iter()
                .filter(|p| !known.contains_key(*p))
                .map(|p| (p.clone(), crate::files::stat_of(p)))
                .collect();
            let summary = dexdrop_core::manifest::Manifest::build(&all)
                .map(|m| (m.files, m.folders, m.total_bytes));
            (all, stats, summary)
        });
        detached(async move {
            let Ok((counted, stats, summary)) = counting.await else {
                return;
            };
            if selection().with_untracked(|s| s.paths != counted) {
                return; // Changed meanwhile: a newer count follows.
            }
            match summary {
                Ok(summary) => selection().update(|s| {
                    s.summary = Some(summary);
                    s.stats.extend(stats);
                }),
                Err(err) => {
                    toast(
                        NoticeKind::Error,
                        format!("Could not read the selection: {err}"),
                    );
                    selection().set(Selection::default());
                }
            }
        });
    }
}

/// Takes one path out: the rest stays as it is on screen (nothing is
/// built again) and is counted anew.
pub fn remove(path: PathBuf) {
    selection().update(|s| {
        s.paths.retain(|p| *p != path);
        s.stats.remove(&path);
        s.summary = None;
    });
    if selection().with_untracked(|s| s.paths.is_empty()) {
        selection().set(Selection::default());
    } else {
        recount();
    }
}

/// Desktops: files from the system's open dialog.
pub fn choose_files() {
    chosen(file_dialog().button_label("Choose").open_files());
}

/// Desktops: folders from the system's open dialog.
pub fn choose_folders() {
    chosen(file_dialog().button_label("Choose").open_folders());
}

/// Selects what the dialog answers: nothing when it was cancelled (an empty
/// list). Where the system has no such dialog, the picker with copies.
fn chosen(picked: Answer<Result<Vec<PathBuf>, String>>) {
    spawn(async move {
        match picked.await {
            Ok(paths) if paths.is_empty() => {}
            Ok(paths) => select(paths),
            Err(_) => choose_staged(Kind::Files),
        }
    });
}

/// What the user asked to pick.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Photos,
    Videos,
    Files,
    Apks,
}

/// Android: APK files from the system's files.
pub fn choose_apks() {
    choose_staged(Kind::Apks);
}

/// Android: adds apps under their names (one APK: sent where it is; split
/// APKs: copied into staging), then to the selection; a card says so
/// meanwhile.
pub fn add_apps(apps: Vec<(crate::files::AppCard, Vec<PathBuf>)>) {
    if apps.is_empty() {
        return;
    }
    set_loading(Some(match apps.as_slice() {
        [(one, _)] => format!("Preparing {}…", one.label),
        many => format!("Preparing {} apps…", many.len()),
    }));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let staging = bridge::state_dir("staging")
            .join(dexdrop_core::hex(&dexdrop_core::random_bytes::<6>()));
        let cards: Vec<crate::files::AppCard> = apps.iter().map(|(c, _)| c.clone()).collect();
        let copying = blocking(move || {
            apps.into_iter()
                .map(|(card, apks)| {
                    let info = dexdrop_net::apps::AppInfo {
                        package: card.package,
                        label: card.label,
                        version: card.version,
                        version_code: 0,
                        system: card.system,
                        size: card.size,
                        apks,
                        icon: card.icon,
                        installed: 0,
                        updated: card.updated,
                        min_sdk: 0,
                        target_sdk: 0,
                    };
                    dexdrop_net::apps::stage(&info, &staging)
                })
                .collect::<Result<Vec<_>, _>>()
        });
        detached(async move {
            let copied = copying.await;
            set_loading(None);
            match copied {
                Ok(Ok(paths)) => {
                    for (path, card) in paths.iter().zip(cards) {
                        crate::pages::apps::remember(path.clone(), card);
                    }
                    select(paths);
                }
                Ok(Err(err)) => toast(
                    NoticeKind::Error,
                    crate::errors::io("Could not add the app", &err),
                ),
                Err(_) => {}
            }
        });
    }
}

/// Phones: the device's media browsed in the app when it has a provider
/// (`pages::library`), else the system's picker.
fn browse_or(category: Category, kind: Kind) {
    if crate::pages::library::offered() {
        push(Route::Library(category));
    } else {
        choose_staged(kind);
    }
}

/// Phones' files: the system's document picker, the documents sent from
/// where they are, nothing copied (Android: `dexdrop_net::assets`; iPhone:
/// `dexdrop_photos`' `ios-doc`); elsewhere the picker that copies.
fn choose_documents() {
    #[cfg(target_os = "android")]
    if crate::pages::library::offered() {
        set_loading(Some("Getting your files…".into()));
        let picking = blocking(|| dexdrop_net::assets::pick_documents(&[]));
        detached(async move {
            let picked = picking.await;
            set_loading(None);
            match picked {
                Ok(Ok(items)) => select(
                    items
                        .iter()
                        .map(dexdrop_core::asset::MediaItem::path)
                        .collect(),
                ),
                Ok(Err(err)) => toast(
                    NoticeKind::Error,
                    crate::errors::io("Could not open the files", &err),
                ),
                Err(_) => {}
            }
        });
        return;
    }
    // iPhone: the document picker in open mode, the files read where they
    // are (dexdrop-photos' `ios-doc`, nothing copied).
    #[cfg(target_os = "ios")]
    if dexdrop_core::asset::provider(dexdrop_photos::DOC_SCHEME).is_some() {
        set_loading(Some("Getting your files…".into()));
        let picking = blocking(dexdrop_photos::pick_documents);
        detached(async move {
            let picked = picking.await;
            set_loading(None);
            match picked {
                Ok(Ok(items)) => select(
                    items
                        .iter()
                        .map(dexdrop_core::asset::MediaItem::path)
                        .collect(),
                ),
                Ok(Err(err)) => toast(
                    NoticeKind::Error,
                    crate::errors::io("Could not open the files", &err),
                ),
                Err(_) => {}
            }
        });
        return;
    }
    choose_staged(Kind::Files);
}

/// Phones give the bytes of picked files, not paths: they are copied to
/// app-private staging first (PRD 15, "OS file providers").
fn choose_staged(kind: Kind) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use nsh_core::file_dialog::FileFilter;
        set_loading(Some(match kind {
            Kind::Photos => "Getting your photos…".into(),
            Kind::Videos => "Getting your videos…".into(),
            Kind::Files => "Getting your files…".into(),
            Kind::Apks => "Getting your APK files…".into(),
        }));
        // Videos, files and APKs: the system's document picker through
        // `file_dialog`, which copies each file to app storage without
        // holding it in memory and with no size limit, so a 5 GB video
        // can be sent. Photos keep the photo library's picker.
        if kind != Kind::Photos {
            let filter = match kind {
                Kind::Videos => Some(FileFilter::new(
                    "Videos",
                    ["mp4", "mov", "m4v", "mkv", "webm", "avi", "3gp"],
                )),
                Kind::Apks => Some(FileFilter::new("Android apps", ["apk"])),
                _ => None,
            };
            let picked = file_dialog()
                .button_label("Choose")
                .filters(filter)
                .open_files();
            detached(async move {
                match picked.await {
                    // Cancelled.
                    Ok(paths) if paths.is_empty() => set_loading(None),
                    Ok(paths) => {
                        let staging = bridge::state_dir("staging");
                        let moved = blocking(move || adopt(paths, &staging)).await;
                        set_loading(None);
                        if let Ok(paths) = moved {
                            select(paths);
                        }
                    }
                    // No path picker here: the byte picker, with its limit.
                    Err(_) => choose_bytes(kind),
                }
            });
            return;
        }
        choose_bytes(kind);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = kind;
}

/// Moves picked copies into DexDrop's staging folder (the engine cleans it
/// up), where a rename is free; a copy that cannot move stays where the
/// picker put it.
#[cfg(not(target_arch = "wasm32"))]
fn adopt(paths: Vec<PathBuf>, staging: &std::path::Path) -> Vec<PathBuf> {
    let dir = staging.join(dexdrop_core::hex(&dexdrop_core::random_bytes::<6>()));
    if std::fs::create_dir_all(&dir).is_err() {
        return paths;
    }
    paths
        .into_iter()
        .map(|path| {
            let Some(name) = path.file_name() else {
                return path;
            };
            let to = dexdrop_core::naming::first_free(&dir, &name.to_string_lossy());
            if std::fs::rename(&path, &to).is_ok() {
                to
            } else {
                path
            }
        })
        .collect()
}

/// The pickers that hand over bytes (photos; others where paths cannot
/// be picked), copied into staging.
fn choose_bytes(kind: Kind) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use nsh_core::{
            file_dialog::FileFilter,
            picker::{FilePickRequest, PickFormat, PickRequest},
        };
        let picked = match kind {
            Kind::Photos => {
                let mut request = PickRequest::new(true, 0);
                // Originals, as they are stored (HEIC stays HEIC).
                request.format = PickFormat::Current;
                pick_images(request)
            }
            Kind::Videos => {
                let mut request = FilePickRequest::new(true, 0);
                request.filters = vec![FileFilter::new(
                    "Videos",
                    ["mp4", "mov", "m4v", "mkv", "webm", "avi", "3gp"],
                )];
                pick_files(request)
            }
            Kind::Files => pick_files(FilePickRequest::new(true, 0)),
            Kind::Apks => {
                let mut request = FilePickRequest::new(true, 0);
                request.filters = vec![FileFilter::new("Android apps", ["apk"])];
                pick_files(request)
            }
        };
        detached(async move {
            let picked = picked.await;
            // The system hands the app each file's bytes, at most 512 MB
            // of them (NSH's picker): a larger one comes with its name and
            // size only. Say so, rather than send it empty.
            let (files, too_large): (Vec<_>, Vec<_>) = picked
                .into_iter()
                .partition(|f| f.status != nsh_core::picker::PickedStatus::TooLarge);
            if !too_large.is_empty() {
                let names: Vec<String> = too_large
                    .iter()
                    .map(|f| format!("{} ({})", f.name, format::bytes(f.len)))
                    .collect();
                toast(
                    NoticeKind::Error,
                    format!(
                        "Too large to send from this phone yet (512 MB at most per file): {}",
                        names.join(", ")
                    ),
                );
            }
            if files.is_empty() {
                set_loading(None);
                return;
            }
            set_loading(Some(if files.len() == 1 {
                "Preparing 1 file…".to_owned()
            } else {
                format!("Preparing {} files…", files.len())
            }));
            let staging = bridge::state_dir("staging");
            let staged = blocking(move || {
                let dir = staging.join(dexdrop_core::hex(&dexdrop_core::random_bytes::<6>()));
                std::fs::create_dir_all(&dir)?;
                let mut paths = Vec::new();
                for file in files {
                    let name = dexdrop_core::pathsafe::sanitize(&file.name)
                        .ok()
                        .and_then(|c| c.into_iter().last())
                        .unwrap_or_else(|| "file".into());
                    let path = dexdrop_core::naming::first_free(&dir, &name);
                    std::fs::write(&path, file.data.bytes())?;
                    paths.push(path);
                }
                Ok::<_, std::io::Error>(paths)
            });
            let staged = staged.await;
            set_loading(None);
            match staged {
                Ok(Ok(paths)) => select(paths),
                Ok(Err(err)) => toast(
                    NoticeKind::Error,
                    crate::errors::io("Could not read the files", &err),
                ),
                Err(_) => {}
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    let _ = kind;
}

pub fn file_paths(uris: &[String]) -> Vec<PathBuf> {
    uris.iter()
        .filter_map(|uri| dexdrop_core::fsutil::file_uri_to_path(uri))
        .collect()
}

/// Sends the selection to `target` and shows its progress.
pub fn send_to(target: Target) {
    let paths = selection().with_untracked(|s| s.paths.clone());
    if paths.is_empty() {
        toast(NoticeKind::Info, "Choose what to send first.");
        return;
    }
    bridge::send(Command::SendFiles { target, paths });
    selection().set(Selection::default());
    picked().set(Picked::default());
    crate::state::picked_code().set(crate::state::PickedCode(None));
    // The transfer's progress, with home behind it: the flow is over.
    reset_to(Route::Transfer(None));
}

fn summary() -> String {
    selection().with(|s| match (s.paths.len(), s.summary) {
        (0, _) => String::new(),
        (_, Some((files, folders, bytes))) => {
            format!(
                "{} · {}",
                format::item_count(files, folders),
                format::bytes(bytes)
            )
        }
        (n, None) => format!("{n} selected"),
    })
}

/// The devices picked before the files that are still listed.
fn picked_peers() -> Vec<PeerInfo> {
    let ids = picked().with(|p| p.ids.clone());
    engine::peers().with(|engine::Peers(peers)| {
        ids.iter()
            .filter_map(|id| peers.iter().find(|p| p.peer_id == *id).cloned())
            .collect()
    })
}

/// Sends the selection to every device picked on Home, as one group (the
/// engine reads the selection once for all), then shows their progress;
/// over the internet on a metered link, once the user agrees.
pub fn send_to_many(ids: Vec<dexdrop_core::identity::PeerId>) {
    if selection().with_untracked(|s| s.paths.is_empty()) {
        toast(NoticeKind::Info, "Choose what to send first.");
        return;
    }
    let targets: Vec<Target> = ids.into_iter().map(Target::Peer).collect();
    let go = move |targets: Vec<Target>| {
        start_group(new_group(), targets);
        selection().set(Selection::default());
        picked().set(Picked::default());
        crate::state::picked_code().set(crate::state::PickedCode(None));
        reset_to(Route::Transfer(None));
    };
    if costs_data(&targets) {
        ui::ask(
            "Send over mobile data?",
            "Some of these devices are not nearby, so the files go over the internet and may use your data plan.",
            "Send",
            move || go(targets.clone()),
        );
        return;
    }
    go(targets);
}

// ---------------------------------------------------------------- send page

pub fn page() -> impl IntoElement {
    let has = move || selection().with(|s| !s.paths.is_empty());
    let busy = move || loading().with(|l| l.0.clone());
    let phone = !desktop_platform();
    view()
        .flex_1()
        .child(body(
            view()
                .gap(px(space::XL))
                // Computers: the choices at the top, where the pointer
                // starts; phones keep them at the foot (`dock`).
                .child(when(move || !phone, kinds))
                .child(when(move || busy().is_some(), move || loading_card(busy)))
                // Phones: touch the other phone and the files go to it.
                .child(when(has, super::tap::send_tap))
                .child(when(has, selected))
                .child(when(
                    move || phone && !has() && busy().is_none(),
                    empty_hero,
                ))
                .child(when(move || !phone && !has(), drop_zone))
                // The newest files, a tap away (computers).
                .child(crate::pages::recent::section())
                // Room for what floats over the bottom.
                .child(dynamic(move || {
                    let room = if phone {
                        dock_height(has())
                    } else if has() {
                        72.0
                    } else {
                        0.0
                    };
                    view().h(px(room))
                })),
        ))
        .child(when(move || phone, dock))
        .child(when(move || !phone && has(), next_bar))
}

/// A thing Send offers to pick from: its mark, its name, what it holds,
/// and what a tap does.
#[derive(Clone, Copy)]
struct Source {
    icon: Icon,
    label: &'static str,
    detail: &'static str,
    hue: ui::Source,
    pick: fn(),
}

impl Source {
    /// The same id everywhere ("Choose files" on computers is "Files" on
    /// phones), for tests that run on every platform.
    fn test_id(&self) -> String {
        format!(
            "pick-{}",
            self.label
                .trim_start_matches("Choose ")
                .to_ascii_lowercase()
        )
    }
}

/// What this platform picks from: files and folders on computers; photos,
/// videos and files on phones, and apps on Android.
fn sources() -> Vec<Source> {
    if desktop_platform() {
        return vec![
            Source {
                icon: Icon::File,
                label: "Choose files",
                detail: "Any kind, any size",
                hue: ui::Source::Files,
                pick: choose_files,
            },
            Source {
                icon: Icon::Folder,
                label: "Choose folder",
                detail: "Everything in it, as it is",
                hue: ui::Source::Folder,
                pick: choose_folders,
            },
            Source {
                icon: Icon::Doc,
                label: "Text",
                detail: "Typed or pasted, sent as a text file",
                hue: ui::Source::Files,
                pick: || push(Route::Text),
            },
        ];
    }
    let mut list = vec![
        Source {
            icon: Icon::Photo,
            label: "Photos",
            detail: "From your photo library",
            hue: ui::Source::Photos,
            pick: || browse_or(Category::Photos, Kind::Photos),
        },
        Source {
            icon: Icon::Video,
            label: "Videos",
            detail: "Any length, as they are",
            hue: ui::Source::Videos,
            pick: || browse_or(Category::Videos, Kind::Videos),
        },
        Source {
            icon: Icon::File,
            label: "Files",
            detail: "Documents and anything else",
            hue: ui::Source::Files,
            pick: choose_documents,
        },
    ];
    if os() == nsh_core::platform::Os::Android {
        list.push(Source {
            icon: Icon::Apps,
            label: "Apps",
            detail: "Installed apps and APK files",
            hue: ui::Source::Apps,
            pick: || push(Route::Apps),
        });
    }
    list
}

/// A source's row on phones: its badge, name and what it holds, and a
/// chevron; as tall as a thumb wants (Apple's HIG: 44 pt at least).
const SOURCE_ROW: f32 = 64.0;
/// The phones' strip of sources while something is chosen.
const SOURCE_STRIP: f32 = 72.0;
/// The main button's height, with the room around it.
const NEXT_BUTTON: f32 = 56.0;

/// How tall the phones' dock is: the room the page keeps under its content.
fn dock_height(has: bool) -> f32 {
    if has {
        space::S + SOURCE_STRIP + space::M + NEXT_BUTTON + space::L
    } else {
        space::S + sources().len() as f32 * SOURCE_ROW + space::L
    }
}

/// Phones: the choices and the way on, at the foot of the screen, where the
/// thumb is. Nothing chosen: every source as a row of a grouped list.
/// Something chosen: the sources as a compact strip to add more, and the
/// button on to a device.
fn dock() -> impl IntoElement {
    let has = move || selection().with(|s| !s.paths.is_empty());
    let mine = crate::state::tab_untracked();
    on_key("enter", move |_| {
        if !crate::state::showing(mine, |r| *r == Route::Send) || !has_selection() {
            return;
        }
        next();
    });
    view()
        .test_id("kinds")
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || -> Length { px(ui::page_bottom(false)).into() })
        .on_layout(ui::foot_bar(None))
        .px(px(space::L))
        .pt(px(space::S))
        .pb(px(space::L))
        .gap(px(space::M))
        .items_center()
        // The page's own color: what scrolls under it stays out of sight.
        .bg(move || theme().background)
        .child(when(move || !has(), source_list))
        .child(when(has, source_strip))
        .child(when(has, || {
            ui::icon_btn_live(Icon::Paperplane, next_label, Variant::Primary)
                .test_id("next")
                .w_full()
                .max_w(px(420.0))
                .on_press(next)
        }))
}

/// Straight to the device or code picked first, else to the device list.
fn next() {
    if let Some(code) = crate::state::picked_code().get_untracked().0 {
        send_to(code_target(&code));
        return;
    }
    let peers = picked_peers();
    match peers.as_slice() {
        [] => push(Route::Devices),
        [one] => send_to(Target::Peer(one.peer_id)),
        many => send_to_many(many.iter().map(|p| p.peer_id).collect()),
    }
}

fn next_label() -> String {
    if let Some(code) = crate::state::picked_code().get().0 {
        return match dexdrop_core::invitation::normalize_code(&code) {
            Some(code) => format!("Send to {}", dexdrop_core::invitation::display_code(&code)),
            None => "Send".to_owned(),
        };
    }
    let peers = picked_peers();
    match peers.as_slice() {
        [] => "Choose device".to_owned(),
        [one] => format!("Send to {}", one.name),
        many => format!("Send to {} devices", many.len()),
    }
}

/// Where a code or invitation sends.
fn code_target(value: &str) -> Target {
    if dexdrop_core::invitation::is_invitation(value) {
        Target::Invitation(value.to_owned())
    } else {
        Target::Code(value.to_owned())
    }
}

/// Phones, nothing chosen yet: the sources as a grouped list, one row each.
fn source_list() -> impl IntoElement {
    let list = sources();
    let last = list.len().saturating_sub(1);
    ui::flat_group()
        .w_full()
        .max_w(px(560.0))
        .children(list.into_iter().enumerate().map(move |(i, s)| {
            view().child(source_row(s)).child(when(
                move || i < last,
                || ui::separator(space::L + 36.0 + space::M),
            ))
        }))
}

fn source_row(s: Source) -> impl IntoElement {
    ui::pressable()
        .accessibility_label(s.label)
        .test_id(&s.test_id())
        .on_press(s.pick)
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(SOURCE_ROW))
        .px(px(space::L))
        .hover(move |st| st.bg(move || theme().muted.opacity(0.5)))
        .active(move |st| st.bg(move || theme().muted))
        .child(ui::source_badge(s.icon, s.hue, 36.0))
        .child(
            view()
                .flex_1()
                .gap(px(1.0))
                .child(
                    text(s.label)
                        .number_of_lines(1)
                        .text_size(px(ui::size::HEADING))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    muted(s.detail)
                        .text_size(px(ui::size::SMALL))
                        .number_of_lines(1),
                ),
        )
        .child(ui::icon(Icon::ChevronRight, 18.0, move || {
            theme().muted_foreground
        }))
}

/// Phones, something chosen: the sources side by side, to add more.
fn source_strip() -> impl IntoElement {
    view()
        .w_full()
        .max_w(px(560.0))
        .flex_row()
        .gap(px(space::S))
        .children(sources().into_iter().map(|s| {
            ui::pressable()
                .accessibility_label(s.label)
                .test_id(&s.test_id())
                .on_press(s.pick)
                .flex_1()
                .h(px(SOURCE_STRIP))
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .rounded(px(ui::radius::lg()))
                .bg(ui::surface)
                .hover(|st| st.opacity(0.92))
                .active(|st| st.scale(ui::pressed(ui::motion::PRESS)))
                .child(ui::source_badge(s.icon, s.hue, 30.0))
                .child(
                    text(s.label)
                        .number_of_lines(1)
                        .text_size(px(ui::size::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
        }))
}

/// Phones, nothing chosen: what the page is for, above the sources.
fn empty_hero() -> impl IntoElement {
    let art = if short_screen() { 110.0 } else { 150.0 };
    // Centered in the room between the header and the choices: the window
    // less the header (about 100 pt), the choices and the tab bar, less
    // the art and two lines of text.
    let room = window().height.0 - 100.0 - dock_height(false) - ui::page_bottom(false);
    let top = ((room - (art + 90.0 + TEXT_LINK)) / 2.0).clamp(space::M, 160.0);
    view()
        .items_center()
        .gap(px(space::S))
        .pt(px(top))
        .child(ui::art(ui::Art::Devices, art))
        .child(
            text("Choose what to send")
                .text_size(px(ui::size::TITLE))
                .font_weight(FontWeight::BOLD)
                .text_center()
                .text_color(move || theme().foreground),
        )
        .child(
            muted("It goes straight to your other device, encrypted.")
                .text_center()
                .max_w(px(300.0)),
        )
        // Text, as a link: the sources below fill a small phone's thumb
        // reach already (FR-037).
        .child(
            ui::icon_btn(Icon::Doc, "Send text", Variant::Plain)
                .test_id("pick-text")
                .on_press(|| push(Route::Text)),
        )
}

/// The room the phones' "Send text" link takes in the hero.
const TEXT_LINK: f32 = 44.0;

/// The name a text goes by: its first line, cleaned of what file names
/// cannot hold and shortened, as a `.txt` file ("Text.txt" when it has no
/// words).
pub fn text_file_name(text: &str) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let cleaned: String = first
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let mut name = String::new();
    for word in words {
        let next = if name.is_empty() {
            word.to_owned()
        } else {
            format!("{name} {word}")
        };
        if next.chars().count() > 40 {
            if name.is_empty() {
                name = word.chars().take(40).collect();
            }
            break;
        }
        name = next;
    }
    let name = name.trim_matches('.').trim();
    if name.is_empty() {
        "Text.txt".to_owned()
    } else {
        format!("{name}.txt")
    }
}

/// Text to send (FR-037), typed or pasted: it goes as a `.txt` file, which
/// any DexDrop (and any other app) opens, and the receiver can copy it.
pub fn text_page() -> impl IntoElement {
    let entry = signal(String::new());
    let add = move || {
        let text = entry.with_untracked(|e| e.clone());
        if text.trim().is_empty() {
            toast(NoticeKind::Info, "Write or paste some text first.");
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // In staging, which the engine tidies once nothing sends it.
            let dir = bridge::state_dir("staging")
                .join(dexdrop_core::hex(&dexdrop_core::random_bytes::<6>()));
            let path = dir.join(text_file_name(&text));
            let written = blocking(move || {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&path, text.as_bytes())?;
                Ok::<_, std::io::Error>(path)
            });
            detached(async move {
                match written.await {
                    Ok(Ok(path)) => {
                        select(vec![path]);
                        crate::state::pop();
                    }
                    Ok(Err(err)) => toast(
                        NoticeKind::Error,
                        crate::errors::io("Could not keep the text", &err),
                    ),
                    Err(_) => {}
                }
            });
        }
    };
    body(
        view()
            .gap(px(space::L))
            .child(muted("It arrives as a text file the other device can open or copy.").w_full())
            .child(
                ui::field("Text", ui::FieldSize::Regular)
                    .test_id("text-entry")
                    .multiline(true)
                    .min_h(px(160.0))
                    .py(px(space::M))
                    .value(move || entry.get())
                    .on_change(move |v: &str| entry.set(v.to_owned()))
                    .placeholder("Write or paste text")
                    .self_stretch(),
            )
            .child(
                ui::icon_btn(Icon::Paste, "Paste", Variant::Secondary)
                    .test_id("paste-text")
                    .on_press(move || {
                        let pasted = clipboard_text();
                        spawn(async move {
                            let text = pasted.await;
                            if text.is_empty() {
                                toast(NoticeKind::Info, "The clipboard has no text.");
                            } else {
                                entry.update(|e| e.push_str(&text));
                            }
                        });
                    }),
            )
            .child(
                ui::icon_btn(Icon::Plus, "Add to send", Variant::Primary)
                    .test_id("add-text")
                    .self_stretch()
                    .disabled(move || entry.with(|e| e.trim().is_empty()))
                    .on_press(add),
            ),
    )
}

/// Computers: the two choices side by side at the top, flat (no shadow),
/// each its badge, name and what it holds.
fn kinds() -> impl IntoElement {
    view()
        .test_id("kinds")
        .flex_row()
        .gap(px(space::M))
        .children(sources().into_iter().map(|s| {
            ui::pressable()
                .accessibility_label(s.label)
                .test_id(&s.test_id())
                .on_press(s.pick)
                .flex_1()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .p(px(space::L))
                .min_h(px(72.0))
                .rounded(px(ui::radius::lg()))
                .bg(ui::surface)
                .hover(move |st| st.bg(move || theme().muted))
                .hover(|st| st.opacity(0.92))
                .active(|st| st.scale(ui::pressed(ui::motion::PRESS)))
                .child(ui::source_badge(s.icon, s.hue, 40.0))
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(
                            text(s.label)
                                .number_of_lines(1)
                                .text_size(px(ui::size::BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            muted(s.detail)
                                .text_size(px(ui::size::SMALL))
                                .number_of_lines(1),
                        ),
                )
        }))
}

/// Computers: a place to drop files and folders, lit while they hover.
fn drop_zone() -> impl IntoElement {
    let dropping = || crate::state::dragging().get().0;
    view()
        .items_center()
        .justify_center()
        .gap(px(space::M))
        .py(px(space::XXL))
        .rounded(px(ui::radius::xl()))
        .bg(move || {
            if dropping() {
                theme().primary.opacity(0.08)
            } else {
                theme().muted.opacity(0.5)
            }
        })
        .style_when(dropping, |s| s.shadow_lg())
        .child(ui::art(ui::Art::Drop, 150.0))
        .child(ui::strong("Drop files or folders here"))
        // Pasting works too (ADR-022): ⌘V on a Mac, Ctrl+V elsewhere.
        .child(muted(
            if matches!(
                os(),
                nsh_core::platform::Os::MacOs | nsh_core::platform::Os::Ios
            ) {
                "Or choose them above, or paste them with \u{2318}V."
            } else {
                "Or choose them above, or paste them with Ctrl+V."
            },
        ))
}

/// Picked files being handed over: a spinner and what is happening.
fn loading_card(what: impl Fn() -> Option<String> + Copy + 'static) -> impl IntoElement {
    ui::tile()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .child(
            view()
                .size(px(44.0))
                .rounded(px(ui::radius::md()))
                .items_center()
                .justify_center()
                .bg(move || theme().primary.opacity(0.12))
                .child(ui::spinner(22.0)),
        )
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(ui::strong(move || what().unwrap_or_default()))
                .child(
                    muted("Large videos take a moment to copy.").text_size(px(ui::size::CAPTION)),
                ),
        )
}

/// A picked path as the selection shows it.
#[derive(Clone, PartialEq)]
struct Pick {
    path: PathBuf,
    name: String,
    folder: bool,
    size: u64,
}

impl Pick {
    /// What the selection knows of `path`: its size once read (0 until
    /// then); nothing here touches the disk.
    fn of(path: &PathBuf, stats: &std::collections::HashMap<PathBuf, (bool, u64)>) -> Self {
        let (folder, size) = stats.get(path).copied().unwrap_or((false, 0));
        Self {
            path: path.clone(),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folder,
            size,
        }
    }

    /// Shown as a tile with its picture: a photo, or a video (a frame of
    /// it, with the play mark).
    fn photo(&self) -> bool {
        !self.folder
            && (crate::files::is_video(&self.name)
                || crate::files::is_image(&self.name) && self.size <= 40 * 1024 * 1024)
    }
}

/// What is selected, each removable: photos as a grid of previews, the
/// rest as a list with their kind and size.
fn selected() -> impl IntoElement {
    let picks = computed(move || {
        selection().with(|s| {
            s.paths
                .iter()
                .map(|p| Pick::of(p, &s.stats))
                .collect::<Vec<_>>()
        })
    });
    // Photos as a grid of previews, the rest as a list.
    let photos = computed(move || {
        picks.with(|p| p.iter().filter(|p| p.photo()).cloned().collect::<Vec<_>>())
    });
    let others = computed(move || {
        picks.with(|p| p.iter().filter(|p| !p.photo()).cloned().collect::<Vec<_>>())
    });
    let counting = move || selection().with(|s| s.summary.is_none());
    // Four across on a phone, six on wider windows.
    let columns: u32 = if ui::mobile() { 4 } else { 6 };
    let inner = if ui::mobile() {
        window().width.0.min(ui::content_width()) - 2.0 * space::L
    } else {
        ui::content_width() - 2.0 * space::XL
    };
    let side = ((inner - (columns - 1) as f32 * space::S) / columns as f32).floor();
    view()
        .gap(px(space::M))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(ui::section("Selected").flex_1())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .child(when(counting, || ui::spinner(14.0)))
                        .child(muted(summary)),
                ),
        )
        // Plain rows in the page's own scroll: a list virtualized against
        // the page (NSH's `ListViewport::Parent`) took the swipe on Android
        // and the page did not scroll. The first ones show; the rest are
        // counted (a selection of thousands stays light).
        .child(when(
            move || !photos.with(Vec::is_empty),
            move || {
                view()
                    .gap(px(space::S))
                    .child(view().flex_row().flex_wrap().gap(px(space::S)).child(each(
                        move || {
                            photos
                                .with(|p| p.iter().take(SHOWN_PHOTOS).cloned().collect::<Vec<_>>())
                        },
                        |p: &Pick| p.path.clone(),
                        move |p, _| photo_tile(p.get_untracked(), side),
                    )))
                    .child(more(move || photos.with(Vec::len), SHOWN_PHOTOS, "item"))
            },
        ))
        .child(when(
            move || !others.with(Vec::is_empty),
            move || {
                view()
                    .gap(px(space::S))
                    // Flat, as the choices under it (no shadow).
                    .child(ui::flat_group().child(each(
                        move || {
                            others.with(|o| o.iter().take(SHOWN_ROWS).cloned().collect::<Vec<_>>())
                        },
                        |p: &Pick| p.path.clone(),
                        |p, index| {
                            view()
                                .child(when(move || index.get() > 0, || ui::separator(72.0)))
                                .child(pick_row(p.get_untracked()))
                        },
                    )))
                    .child(more(move || others.with(Vec::len), SHOWN_ROWS, "file"))
            },
        ))
}

/// How many picked photos and other files show; the rest are counted.
const SHOWN_PHOTOS: usize = 60;
const SHOWN_ROWS: usize = 120;

/// "And 380 more files", under a list cut at `shown`.
fn more(
    total: impl Fn() -> usize + Copy + 'static,
    shown: usize,
    what: &'static str,
) -> impl IntoElement {
    when(
        move || total() > shown,
        move || {
            muted(move || {
                let n = total() - shown;
                format!("And {n} more {what}{}", if n == 1 { "" } else { "s" })
            })
            .w_full()
            .text_center()
        },
    )
}

/// A picked file or folder that is not a photo: its kind (or the app an
/// APK installs, or a play button for a video), name, size, and a button
/// to remove it.
fn pick_row(pick: Pick) -> View {
    let name = pick.name.clone();
    let path = pick.path.clone();
    // An APK shows the app it installs, once read.
    let at = signal(pick.path.clone());
    let label = signal(pick.name.clone());
    // Its kind and size as the selection reads them: the row is made at
    // once, before the size is known (it showed "0 B" beside a summary
    // that had it).
    let stat = move || {
        selection().with(|s| {
            at.with(|p| s.stats.get(p).copied())
                .unwrap_or((pick.folder, pick.size))
        })
    };
    crate::files::want_app_card(&pick.path);
    let card = move || crate::files::app_card(&at.get());
    // The picture follows what it shows (a folder, an app, a video, a
    // file), not every change to the selection: one memo of that, so a
    // size arriving or another row leaving does not build it again.
    let shape = computed(move || (stat().0, card().map(|a| a.icon), label.get()));
    let glyph = dynamic(move || {
        let (folder, app, _) = shape.get();
        if folder {
            ui::kind_glyph(Icon::Folder, 44.0)
        } else if let Some(icon) = app {
            crate::files::app_icon(icon.as_deref(), 44.0)
        } else {
            let (at, label) = untracked(|| (at.get(), label.get()));
            if crate::files::is_audio(&label) {
                play_thumb(at, label)
            } else {
                crate::files::thumb(&label, None, 44.0, ui::radius::md())
            }
        }
    });
    ui::row(
        glyph,
        move || card().map(|a| a.label).unwrap_or_else(|| label.get()),
        move || {
            let (folder, size) = stat();
            match card() {
                Some(a) => crate::files::app_detail(&a, size),
                None if folder => "Folder".to_owned(),
                None => format::bytes(size),
            }
        },
        ui::round_btn(Icon::X, format!("Remove {name}"), Variant::Secondary, 28.0)
            .on_press(move || remove(path.clone())),
    )
}

/// A picked song: its kind with the play mark, which plays it in the app.
fn play_thumb(path: PathBuf, name: String) -> View {
    view().child(
        ui::pressable()
            .accessibility_label(format!("Play {name}"))
            .on_press(move || crate::files::open(path.clone()))
            .hover(|s| s.opacity(0.92))
            .active(|s| s.scale(ui::pressed(ui::motion::PRESS)))
            .child(crate::files::thumb(&name, None, 44.0, ui::radius::md()))
            .child(
                view()
                    .absolute()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(ui::play_mark(22.0)),
            ),
    )
}

/// A picked photo or video: its picture (a video's frame, with the play
/// mark), which opens it, and a button to remove it.
fn photo_tile(pick: Pick, side: f32) -> impl IntoElement {
    let path = pick.path.clone();
    let shown = pick.path.clone();
    let previewed = pick.path.clone();
    // Its own picture, in a memo: the thumbnails and posters are shared,
    // and one arriving for another tile must not make this one again.
    let picture = computed(move || crate::files::preview(&previewed));
    let video = crate::files::is_video(&pick.name);
    let name = pick.name.clone();
    view()
        .size(px(side))
        .child(
            ui::pressable()
                .accessibility_label(format!(
                    "{} {}",
                    if video { "Play" } else { "View" },
                    pick.name
                ))
                .on_press(move || crate::files::open(shown.clone()))
                .hover(|s| s.opacity(0.92))
                .active(|s| s.scale(ui::pressed(ui::motion::PRESS)))
                // The picture follows when it is made (a library
                // thumbnail, a video's frame).
                .child(dynamic(move || {
                    picture
                        .with(|p| crate::files::thumb(&name, p.as_deref(), side, ui::radius::lg()))
                }))
                // The play mark at the foot, clear of the remove button.
                .children(video.then(|| {
                    view()
                        .absolute()
                        .left(px(6.0))
                        .bottom(px(6.0))
                        .child(ui::play_mark(24.0))
                })),
        )
        .child(
            ui::pressable()
                .accessibility_label(format!("Remove {}", pick.name))
                .on_press(move || remove(path.clone()))
                .absolute()
                .top(px(2.0))
                .right(px(2.0))
                .size(px(ui::hit()))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .size(px(24.0))
                        .rounded(px(ui::radius::md()))
                        .items_center()
                        .justify_center()
                        .bg(ui::media_chip)
                        .child(ui::icon(Icon::X, 12.0, ui::on_media)),
                ),
        )
}

/// Computers: the action floating at the foot of the send page: straight
/// to the device picked first, else to the device list. Return does the
/// same.
fn next_bar() -> impl IntoElement {
    let mine = crate::state::tab_untracked();
    on_key("enter", move |_| {
        if !crate::state::showing(mine, |r| *r == Route::Send) || !has_selection() {
            return;
        }
        next();
    });
    view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || -> Length { px(ui::page_bottom(false)).into() })
        .on_layout(ui::foot_bar(None))
        .px(px(space::L))
        .pb(px(space::L))
        .items_center()
        .child(
            ui::icon_btn_live(Icon::Paperplane, next_label, Variant::Primary)
                .test_id("next")
                .w_full()
                .max_w(px(420.0))
                .shadow_lg()
                .on_press(next),
        )
}

// ---------------------------------------------------------------- devices

pub fn devices_page() -> impl IntoElement {
    // Everything sent from this page is one group: tap a device and it is
    // sent to at once while the list stays, tap another and it is sent to
    // as well (the engine reads the selection once for all of them).
    let group = new_group();
    let peers = move || engine::peers().with(|engine::Peers(peers)| peers.clone());
    let me = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.device_name.clone())
                .unwrap_or_default()
        })
    };
    let my_platform = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.platform.clone())
                .unwrap_or_default()
        })
    };
    // Nearby devices not sent to yet: "Send to all" sends to these.
    let unsent = move || {
        engine::peers().with(|engine::Peers(peers)| {
            engine::transfers().with(|engine::Transfers(transfers)| {
                peers
                    .iter()
                    .filter(|p| p.nearby)
                    .filter(|p| {
                        !transfers
                            .iter()
                            .any(|t| t.group == Some(group) && t.peer_id == Some(p.peer_id))
                    })
                    .map(|p| p.peer_id)
                    .collect::<Vec<_>>()
            })
        })
    };
    let sent_any = move || {
        engine::transfers()
            .with(|engine::Transfers(transfers)| transfers.iter().any(|t| t.group == Some(group)))
    };
    // The keyboard: Up and Down move a highlight through the devices,
    // Return sends to the highlighted one (else the first), A to all nearby.
    // The highlight is a device, not a place in the list: discovery
    // reorders the list, and Return must send where the user pointed.
    let focus = signal(None::<dexdrop_core::identity::PeerId>);
    let mine = crate::state::tab_untracked();
    let here = move || crate::state::showing(mine, |r| *r == Route::Devices);
    let ids = move || {
        engine::peers().with_untracked(|engine::Peers(peers)| {
            peers.iter().map(|p| p.peer_id).collect::<Vec<_>>()
        })
    };
    // The device `step` places from the highlighted one, held to the list.
    let moved = move |step: isize| {
        let ids = ids();
        if ids.is_empty() {
            return;
        }
        let at = focus
            .get_untracked()
            .and_then(|id| ids.iter().position(|p| *p == id));
        let next = match at {
            None => 0,
            Some(i) => (i as isize + step).clamp(0, ids.len() as isize - 1) as usize,
        };
        focus.set(Some(ids[next]));
    };
    let repeat = || KeyOptions {
        repeat: true,
        ..Default::default()
    };
    on_key_with("down", repeat(), move |_| {
        if here() {
            moved(1)
        }
    });
    on_key_with("up", repeat(), move |_| {
        if here() {
            moved(-1)
        }
    });
    on_key("enter", move |_| {
        if !here() {
            return;
        }
        let ids = ids();
        let target = focus
            .get_untracked()
            .filter(|id| ids.contains(id))
            .or_else(|| ids.first().copied());
        if let Some(id) = target {
            tap_device(group, id);
        }
    });
    on_key("a", move |_| {
        if here() {
            let targets: Vec<Target> = unsent().into_iter().map(Target::Peer).collect();
            send_group(group, targets);
        }
    });
    view()
        .flex_1()
        .child(body(
            view()
                .gap(px(space::XL))
                .child(
                    view()
                        .items_center()
                        .gap(px(space::M))
                        // Smaller on short screens: the devices are what this
                        // page is for, and they should not start under the
                        // tab bar.
                        .child(ui::radar(
                            if short_screen() { 140.0 } else { 220.0 },
                            ui::avatar(
                                me,
                                my_platform,
                                crate::state::my_avatar,
                                if short_screen() { 56.0 } else { 72.0 },
                            ),
                        ))
                        .child(muted(move || {
                            let n = engine::peers().with(|engine::Peers(peers)| {
                                peers.iter().filter(|p| p.nearby).count()
                            });
                            match n {
                                0 => "Looking for devices…".to_owned(),
                                1 => "1 device nearby".to_owned(),
                                n => format!("{n} devices nearby · tap each to send"),
                            }
                        })),
                )
                .child(when(
                    move || engine::peers().with(|engine::Peers(peers)| !peers.is_empty()),
                    move || {
                        ui::group().child(each(
                            peers,
                            |p: &PeerInfo| p.peer_id,
                            move |p, i| {
                                view()
                                    .child(when(move || i.get() > 0, || ui::separator(76.0)))
                                    .child(device_row(p, group, move || {
                                        focus.get() == Some(p.with(|p| p.peer_id))
                                    }))
                            },
                        ))
                    },
                ))
                // Below the devices, which stay high on small screens.
                .child(when(
                    move || unsent().len() >= 2,
                    move || {
                        ui::group()
                            .child(ui::nav_row(
                                ui::glyph(Icon::Paperplane, 30.0),
                                move || format!("Send to all {} nearby", unsent().len()),
                                "",
                                move || {
                                    let targets = unsent().into_iter().map(Target::Peer).collect();
                                    send_group(group, targets);
                                },
                            ))
                            .test_id("send-to-all")
                    },
                ))
                .child(
                    ui::group()
                        .child(ui::nav_row(
                            ui::glyph(Icon::Keypad, 30.0),
                            "Use a code",
                            "",
                            open_code,
                        ))
                        // Whoever opens the invitation dials this device: a
                        // browser through its relay (ADR-012), a device
                        // nearby or on the direct link this one hosts
                        // (ADR-011 phase 5, for one that cannot host).
                        .child(ui::separator(56.0))
                        .child(
                            ui::nav_row(
                                ui::glyph(Icon::Qr, 30.0),
                                "Show an invitation",
                                move || {
                                    if internet_on() {
                                        "For a browser, or a device not on this Wi\u{2011}Fi"
                                    } else {
                                        "For a device not on this Wi\u{2011}Fi"
                                    }
                                },
                                || send_to(Target::Browser),
                            )
                            .test_id("send-to-browser"),
                        )
                        // Xender Web's way, with no internet: this device
                        // serves the page and the files (ADR-029).
                        .child(when(crate::pages::webshare::available, || {
                            ui::separator(56.0)
                        }))
                        .child(crate::pages::webshare::row(
                            "send-to-local-browser",
                            "No internet needed",
                            || {
                                let paths = selection().with_untracked(|s| s.paths.clone());
                                if paths.is_empty() {
                                    toast(NoticeKind::Info, "Choose what to send first.");
                                } else {
                                    crate::pages::webshare::start(paths);
                                }
                            },
                        )),
                ),
        ))
        .child(when(sent_any, move || progress_bar(group)))
}

/// Transfers over the internet run on this device.
fn internet_on() -> bool {
    engine::status()
        .with(|engine::EngineStatus(status)| status.as_ref().is_some_and(|s| s.internet))
}

fn short_screen() -> bool {
    nsh_core::element::window().height.0 < 720.0
}

/// An id for what is sent from one visit to the device list.
fn new_group() -> TransferId {
    #[cfg(not(target_arch = "wasm32"))]
    {
        dexdrop_core::random_id()
    }
    // The web preview sends nothing; any id unique to the page will do.
    #[cfg(target_arch = "wasm32")]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&NEXT.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        id
    }
}

/// Whether sending to `targets` would use a link that costs the user
/// (FR-072): one of them is reached over the internet while the system
/// calls the network expensive (mobile data, a phone's hotspot, a metered
/// Wi-Fi) or constrained (Low Data Mode, Data Saver). Nearby devices are
/// reached over the local network, which costs nothing. Platforms that
/// cannot tell (Windows, Linux) never ask.
fn costs_data(targets: &[Target]) -> bool {
    let net = network();
    if !(net.expensive || net.constrained) {
        return false;
    }
    engine::peers().with_untracked(|engine::Peers(peers)| {
        targets.iter().any(|t| match t {
            Target::Peer(id) => peers.iter().any(|p| p.peer_id == *id && !p.nearby),
            _ => false,
        })
    })
}

/// Sends the selection to `targets` as part of `group`, staying on the
/// device list; over the internet on a metered link, once the user agrees.
fn send_group(group: TransferId, targets: Vec<Target>) {
    if selection().with_untracked(|s| s.paths.is_empty()) {
        toast(NoticeKind::Info, "Choose what to send first.");
        return;
    }
    if targets.is_empty() {
        return;
    }
    if costs_data(&targets) {
        let size = selection()
            .with_untracked(|s| s.summary)
            .map(|(_, _, bytes)| format!(" ({})", format::bytes(bytes)))
            .unwrap_or_default();
        let (title, link) = if network().expensive {
            (
                "Send over mobile data?",
                "You are on mobile data or a metered network",
            )
        } else {
            ("Send with Data Saver on?", "Data Saver is on")
        };
        ui::ask(
            title,
            format!(
                "{link}. This device is not nearby, so the files{size} go over the internet and may use your data plan."
            ),
            "Send",
            move || start_group(group, targets),
        );
        return;
    }
    start_group(group, targets);
}

fn start_group(group: TransferId, targets: Vec<Target>) {
    let paths = selection().with_untracked(|s| s.paths.clone());
    if paths.is_empty() {
        return;
    }
    crate::device::buzz(crate::device::Buzz::Tap);
    bridge::send(Command::Send {
        targets,
        paths,
        group: Some(group),
    });
}

/// The latest transfer of `group` to `peer`.
fn sent_to(group: TransferId, peer: dexdrop_core::identity::PeerId) -> Option<TransferSnapshot> {
    engine::transfers().with(|engine::Transfers(transfers)| {
        transfers
            .iter()
            .find(|t| t.group == Some(group) && t.peer_id == Some(peer))
            .cloned()
    })
}

/// Once something is sent: on to the progress (of the one transfer, or
/// all of them), the selection done with.
fn progress_bar(group: TransferId) -> impl IntoElement {
    view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || -> Length { px(ui::page_bottom(false)).into() })
        .on_layout(ui::foot_bar(None))
        .px(px(space::L))
        .pb(px(space::L))
        .items_center()
        .child(
            ui::icon_btn(Icon::Paperplane, "See progress", Variant::Primary)
                .test_id("see-progress")
                .w_full()
                .max_w(px(420.0))
                .shadow_lg()
                .on_press(move || {
                    let ids: Vec<TransferId> =
                        engine::transfers().with_untracked(|engine::Transfers(transfers)| {
                            transfers
                                .iter()
                                .filter(|t| t.group == Some(group))
                                .map(|t| t.id)
                                .collect()
                        });
                    selection().set(Selection::default());
                    picked().set(Picked::default());
                    reset_to(Route::Transfer(match ids.as_slice() {
                        [one] => Some(*one),
                        _ => None,
                    }));
                }),
        )
}

/// A device tapped (or chosen with Return): sends to it, or opens its
/// transfer while that one is still going.
fn tap_device(group: TransferId, peer: dexdrop_core::identity::PeerId) {
    match sent_to(group, peer) {
        Some(t) if !t.state.is_finished() => push(Route::Transfer(Some(t.id))),
        _ => send_group(group, vec![Target::Peer(peer)]),
    }
}

fn device_row(
    peer: ReadSignal<PeerInfo>,
    group: TransferId,
    highlighted: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let name = move || peer.with(|p| p.name.clone());
    let platform = move || peer.with(|p| p.platform.clone());
    let id = move || peer.with_untracked(|p| p.peer_id);
    // What was sent to this device from this page, as it goes.
    let sent =
        computed(move || sent_to(group, id()).map(|t| (t.id, t.state.clone(), t.progress())));
    let detail = move || {
        if let Some((_, state, progress)) = sent.get() {
            return match state {
                TransferState::Transferring => format!("Sending · {}%", (progress * 100.0).floor()),
                TransferState::Waiting => "Waiting for them to accept".to_owned(),
                TransferState::Completed => "Sent".to_owned(),
                other => crate::pages::transfer::short_state(&other).to_owned(),
            };
        }
        peer.with(|p| {
            let mut parts = Vec::new();
            if p.proximity != dexdrop_core::api::Proximity::Far {
                parts.push(ui::CLOSE_BY.to_owned());
            }
            parts.push(platform_label(&p.platform).to_owned());
            match ui::via_label(p.via) {
                Some(via) => parts.push(via.into()),
                None if !p.nearby => parts.push("Over the internet".into()),
                None => {}
            }
            if p.trusted {
                parts.push("Trusted".into());
            }
            if let Some(rate) = p.last_rate {
                parts.push(format::rate(rate));
            }
            parts.join(" · ")
        })
    };
    let moving = move || {
        sent.get()
            .is_some_and(|(_, s, _)| !s.is_finished() && !matches!(s, TransferState::Paused { .. }))
    };
    // A memo: `sent` changes with every progress tick, the glyph it
    // selects only once.
    let done = computed(move || {
        sent.get()
            .is_some_and(|(_, s, _)| s == TransferState::Completed)
    });
    ui::pressable()
        .test_id("device-row")
        .accessibility_label(move || {
            let name = peer.with(|p| p.name.clone());
            Some(SharedString::from(match sent.get() {
                Some((_, state, _)) => {
                    format!("{name}, {}", crate::pages::transfer::short_state(&state))
                }
                None => format!("Send to {name}"),
            }))
        })
        // Sent to already and still going: its progress, to pause or
        // cancel; once over, a tap sends again.
        .on_press(move || tap_device(group, id()))
        .bg(move || {
            if highlighted() {
                theme().muted
            } else {
                theme().muted.opacity(0.0)
            }
        })
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::L))
        .py(px(space::M))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.5)))
        .active(move |s| s.bg(move || theme().muted))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.6)))
        .child(ui::far_avatar(
            name,
            platform,
            move || peer.with(|p| p.avatar.clone()),
            48.0,
            move || !peer.with(|p| p.nearby),
        ))
        .child(
            view()
                .flex_1()
                .gap(px(4.0))
                .child(ui::strong(name).number_of_lines(1))
                .child(muted(detail).number_of_lines(1))
                .child(when(moving, move || {
                    ui::progress(move || sent.get().map_or(0.0, |(_, _, p)| p), false)
                        .accessibility_label("Progress")
                })),
        )
        .child(dynamic(move || {
            if done.get() {
                ui::soft_glyph(Icon::Check, ui::Tone::Success, 36.0).into_element()
            } else {
                ui::soft_glyph(Icon::Paperplane, ui::Tone::Accent, 36.0).into_element()
            }
        }))
}

// ---------------------------------------------------------------- code

/// Whether the code sheet shows (Home's and Send's *Enter a code*).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct CodeSheet(pub bool);

fn code_sheet() -> Signal<CodeSheet> {
    global::<CodeSheet>()
}

/// Opens *Enter a code*: a sheet over the page, its field focused.
pub fn open_code() {
    code_sheet().set(CodeSheet(true));
}

/// Whether *Enter a code* shows. Tracked.
pub fn code_showing() -> bool {
    code_sheet().get().0
}

fn close_code() {
    code_sheet().set(CodeSheet(false));
}

/// *Enter a code* (FR-021), mounted once by the shell: a sheet with the
/// field focused, Paste inside it, the QR code's two ways under it, and
/// Send. A whole code typed, or an invitation pasted, scanned or read from
/// a picture, goes at once.
pub fn code_overlay() -> impl IntoElement {
    ui::panel_sheet(
        "Enter a code",
        "code-close",
        code_showing,
        close_code,
        code_form(),
    )
}

/// Send with a typed code or a pasted invitation (FR-021). Made each time
/// the sheet opens, so it starts empty.
fn code_form() -> impl IntoElement {
    let entry = signal(String::new());
    // Phones with a camera scan the other device's QR code (FR-024).
    let camera = signal(false);
    spawn(async move { camera.set(can_scan().await) });
    let submit = move || {
        // Once one went, the sheet is on its way down: what is still typed
        // or pasted meanwhile goes nowhere.
        if !code_sheet().get_untracked().0 {
            return;
        }
        let value = entry.get_untracked();
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        // A sender's invitation (it shows one for whoever takes its
        // files): this device takes them, nothing to choose.
        if sender_invitation(value).is_some() {
            close_code();
            take(value);
            return;
        }
        if !dexdrop_core::invitation::is_invitation(value)
            && dexdrop_core::invitation::normalize_code(value).is_none()
        {
            toast(
                NoticeKind::Error,
                "Enter the 8-character code, like K7P2-QX9M.",
            );
            return;
        }
        close_code();
        if !has_selection() {
            // Nothing chosen yet (Home's "Enter a code"): choose, then
            // Send's button goes to this code.
            crate::state::picked_code().set(crate::state::PickedCode(Some(value.to_owned())));
            crate::state::picked().set(Picked::default());
            crate::state::reset_to(Route::Send);
            return;
        }
        send_to(code_target(value));
    };
    // A whole code typed, an invitation pasted or scanned: it goes at once,
    // with no Send to press (once per value, so editing it does not resend).
    let tried = signal(String::new());
    let go = move |value: &str, ready: bool| {
        if ready && tried.get_untracked() != value {
            tried.set(value.to_owned());
            submit();
        }
    };
    // Pasted, scanned or read by tapping: it arrives whole, and goes (an
    // invitation that does not read says why).
    let enter = move |value: String| {
        entry.set(value.clone());
        let value = value.trim();
        let ready = sender_invitation(value).is_some()
            || dexdrop_core::invitation::is_invitation(value)
            || dexdrop_core::invitation::normalize_code(value).is_some();
        go(value, ready);
    };
    // Typed: a code once it has its eight characters, an invitation once
    // it reads whole (typed by hand, its start already looks like one).
    let typed = move |value: String| {
        entry.set(value.clone());
        let value = value.trim();
        let ready = dexdrop_core::invitation::Invitation::decode(value, unix_now()).is_ok()
            || dexdrop_core::invitation::normalize_code(value).is_some();
        go(value, ready);
    };
    let paste = move || {
        let pasted = clipboard_text();
        spawn(async move {
            let text = pasted.await;
            if text.trim().is_empty() {
                toast(NoticeKind::Info, "The clipboard is empty.");
            } else {
                enter(text.trim().to_owned());
            }
        });
    };
    view()
        .gap(px(space::L))
        .child(
            muted("The 8 characters the other device shows, or its invitation")
                .text_size(px(ui::size::SMALL)),
        )
        // The field, with Paste at its end, inside it.
        .child(
            view()
                .self_stretch()
                .child(
                    ui::field("Code or invitation", ui::FieldSize::Large)
                        .test_id("code-entry")
                        .auto_focus(true)
                        .value(move || entry.get())
                        .on_change(move |v: &str| typed(v.to_owned()))
                        .on_submit(move |_: &str| submit())
                        .placeholder("K7P2-QX9M")
                        .auto_capitalize(AutoCapitalize::Characters)
                        // A code, not words: no corrections, and Return goes.
                        .auto_correct(false)
                        .return_key_type(ReturnKeyType::Go)
                        // Room for Paste on both sides, so the code stays
                        // centered.
                        .px(px(56.0))
                        .self_stretch(),
                )
                .child(
                    view()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(space::S))
                        .justify_center()
                        .child(
                            ui::round_btn(Icon::Paste, "Paste", Variant::Secondary, 40.0)
                                .test_id("code-paste")
                                .on_press(paste),
                        ),
                ),
        )
        // Scan QR only on a device with a camera: rebuilt when that is
        // known.
        .child(dynamic(move || {
            let mut tiles = Vec::new();
            if camera.get() {
                tiles.push(
                    ui::action_tile(Icon::Camera, "Scan QR", Variant::Plain)
                        .bg(move || theme().muted)
                        .test_id("scan-qr")
                        .on_press(move || scan_qr(enter))
                        .into_element(),
                );
            }
            tiles.push(
                ui::action_tile(Icon::Photo, "QR picture", Variant::Plain)
                    .bg(move || theme().muted)
                    .test_id("code-picture")
                    .on_press(move || read_qr_picture(enter))
                    .into_element(),
            );
            ui::tile_row(tiles)
        }))
        .child(
            ui::icon_btn(Icon::Paperplane, "Send", Variant::Primary)
                .test_id("code-send")
                .self_stretch()
                .disabled(move || entry.with(|e| e.trim().is_empty()))
                .on_press(submit),
        )
}

/// The sending device's name, if `text` is a sender's invitation (one that
/// waits for whoever takes its files: `for_browser`, ADR-011 phase 5).
pub fn sender_invitation(text: &str) -> Option<String> {
    let inv = dexdrop_core::invitation::Invitation::decode(text.trim(), unix_now()).ok()?;
    inv.for_browser.then_some(inv.name)
}

/// Takes what a sender's invitation offers: this device dials it (joining
/// the network it hosts if need be) and its offer arrives as a request.
/// Anything else says what to do instead.
pub fn take(text: &str) {
    let text = text.trim();
    match sender_invitation(text) {
        Some(name) => {
            bridge::send(Command::Take(text.to_owned()));
            toast(NoticeKind::Info, format!("Connecting to {name}…"));
        }
        None if dexdrop_core::invitation::is_invitation(text) => toast(
            NoticeKind::Error,
            "That invitation is for sending to that device: choose files in Send.",
        ),
        None => toast(
            NoticeKind::Error,
            "That is not an invitation. Copy the one the sending device shows.",
        ),
    }
}

/// The invitation in a picture's QR code, read off the UI thread.
async fn decode_qr(
    bytes: Vec<u8>,
) -> Option<Result<String, dexdrop_core::invitation::InviteError>> {
    bridge::off_thread(move || dexdrop_core::invitation::read_qr_image(&bytes)).await
}

/// Whether this device can scan a QR code: live (`dexdrop-scan`, phones
/// with a camera), else by taking a photo (`nsh-extra`'s camera).
pub async fn can_scan() -> bool {
    dexdrop_scan::available() || nsh_extra::camera::available().await
}

/// Reads the other device's QR code (FR-024). Live where the device can
/// (docs/SCANNING.md): the camera full screen until it sees an invitation,
/// which goes to `then` at once, with nothing to press; other codes are
/// passed over. Elsewhere the system's camera takes a photo of it
/// (`nsh-extra`'s `camera`), read as a picture is (FR-025) and not kept.
pub fn scan_qr(then: impl FnOnce(String) + 'static) {
    if dexdrop_scan::available() {
        spawn(async move {
            match bridge::off_thread(dexdrop_scan::scan_invitation).await {
                Some(Ok(Some(text))) => then(text),
                Some(Ok(None)) | None => {}
                Some(Err(err)) => toast(
                    NoticeKind::Error,
                    crate::errors::plain(
                        &err.to_string(),
                        "The camera could not start. Try again.",
                    ),
                ),
            }
        });
        return;
    }
    take_qr_photo(then);
}

/// Takes a photo of the other device's QR code with the system's camera
/// and reads it as a picture. The photo comes scaled to 2048 px, where QR
/// modules stay several pixels wide.
fn take_qr_photo(then: impl FnOnce(String) + 'static) {
    let mut request = nsh_extra::camera::PhotoRequest::default();
    request.max_dimension = Some(nsh_core::geometry::DevicePixels(2048));
    spawn(async move {
        match nsh_extra::camera::take_photo(request).await {
            Ok(Some(photo)) => apply_qr(then, decode_qr(photo.data.bytes().to_vec()).await),
            Ok(None) => {}
            Err(err) if err.code.as_deref() == Some(nsh_extra::camera::DENIED) => toast(
                NoticeKind::Error,
                "DexDrop may not use the camera: allow it in the system's settings.",
            ),
            Err(err) => toast(
                NoticeKind::Error,
                crate::errors::failed("Could not take a photo", err.message),
            ),
        }
    });
}

/// Reads a QR invitation from a screenshot or photo (FR-025).
pub fn read_qr_picture(then: impl FnOnce(String) + 'static) {
    if desktop_platform() {
        let picked = file_dialog()
            .filter(nsh_core::file_dialog::FileFilter::new(
                "Pictures",
                ["png", "jpg", "jpeg", "webp"],
            ))
            .button_label("Read")
            .open_file();
        spawn(async move {
            let Ok(Some(path)) = picked.await else {
                return;
            };
            let read = bridge::off_thread(move || std::fs::read(path)).await;
            let Some(Ok(bytes)) = read else {
                toast(NoticeKind::Error, "Could not open the picture.");
                return;
            };
            apply_qr(then, decode_qr(bytes).await);
        });
    } else {
        let picked = pick_images(nsh_core::picker::PickRequest::new(false, 1));
        spawn(async move {
            let Some(file) = picked.await.into_iter().next() else {
                return;
            };
            let bytes = file.data.bytes().to_vec();
            apply_qr(then, decode_qr(bytes).await);
        });
    }
}

fn apply_qr(
    then: impl FnOnce(String),
    read: Option<Result<String, dexdrop_core::invitation::InviteError>>,
) {
    match read {
        Some(Ok(text)) => {
            toast(NoticeKind::Success, "Invitation read.");
            then(text);
        }
        Some(Err(err)) => toast(NoticeKind::Error, err.to_string()),
        None => {}
    }
}

#[cfg(test)]
mod launch_tests {
    use super::launch_paths;

    /// Explorer's Send to passes absolute paths: they are taken; relative
    /// names and missing files are not. A command line with options (NSH's
    /// test host: `--data-dir <folder>`) hands over nothing, not even the
    /// folder after the option (CI run 145).
    #[test]
    fn a_launch_hands_over_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Talk.pdf");
        std::fs::write(&file, b"x").unwrap();
        let args = [
            file.display().to_string(),
            "relative.txt".to_owned(),
            dir.path().join("gone.txt").display().to_string(),
        ];
        assert_eq!(launch_paths(args.into_iter()), vec![file.clone()]);
        let host = ["--data-dir".to_owned(), dir.path().display().to_string()];
        assert!(launch_paths(host.into_iter()).is_empty());
        let mixed = ["--minimized".to_owned(), file.display().to_string()];
        assert!(launch_paths(mixed.into_iter()).is_empty());
    }
}

#[cfg(test)]
mod text_tests {
    use super::text_file_name;

    /// A text goes by its first words, cleaned of what file names cannot
    /// hold, at most 40 characters, as a `.txt` file.
    #[test]
    fn a_text_is_named_by_its_first_line() {
        assert_eq!(text_file_name("Meeting at 5\nRoom 2"), "Meeting at 5.txt");
        assert_eq!(
            text_file_name("\n\n  https://a.b/c?d  "),
            "https a.b c d.txt"
        );
        assert_eq!(text_file_name("   \n\t"), "Text.txt");
        assert_eq!(text_file_name("../.."), "Text.txt");
        let long =
            text_file_name("The quick brown fox jumps over the lazy dog and keeps on running");
        assert_eq!(long, "The quick brown fox jumps over the lazy.txt");
        assert_eq!(text_file_name(&"x".repeat(80)).len(), 44);
    }
}
