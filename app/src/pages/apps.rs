//! Android: choosing apps to send. Each installed app is listed with its
//! icon, name, version, size and when it was updated; the chosen ones are
//! copied as APKs under their names ("Maps 11.2.apk") into the selection.
//! APK files already on the phone are picked from the system's files.
//! Flat grouped lists (no shadows), as Send's choices; "Add" sits at the
//! foot of the screen, in thumb reach.

use std::path::PathBuf;

use dexdrop_core::format;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    files::{AppCard, app_cards},
    pages::{body, send},
    state::pop,
    ui::{self, Icon, Variant, muted, space},
};

/// The apps, once listed: each with its APKs.
#[derive(Clone, PartialEq)]
struct Listed {
    card: AppCard,
    apks: Vec<PathBuf>,
}

#[derive(Clone, PartialEq)]
enum Apps {
    Loading,
    Ready(Vec<Listed>),
    Failed(String),
}

pub fn page() -> impl IntoElement {
    let apps = signal(Apps::Loading);
    let query = signal(String::new());
    let chosen = signal(Vec::<String>::new());
    let show_system = signal(false);
    load(apps);

    let shown = move |system: bool| {
        let q = query.get().to_lowercase();
        apps.with(|a| match a {
            Apps::Ready(list) => list
                .iter()
                .filter(|l| l.card.system == system)
                .filter(|l| {
                    q.is_empty()
                        || l.card.label.to_lowercase().contains(&q)
                        || l.card.package.to_lowercase().contains(&q)
                })
                .cloned()
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
    };
    let count = move || chosen.with(|c| c.len());

    view()
        .flex_1()
        .child(body(
            view()
                .gap(px(space::L))
                .child(apk_files())
                .child(search(query))
                .child(dynamic(move || match apps.get() {
                    // Rows in the shape of the list to come, while it
                    // is read: no words over them (a screen reader hears
                    // that it loads).
                    Apps::Loading => loading().into_element(),
                    Apps::Failed(why) => ui::empty(
                        ui::Art::Apps,
                        crate::errors::plain(&why, "Your apps could not be listed. Try again."),
                    )
                    .into_element(),
                    Apps::Ready(_) => view()
                        .gap(px(space::L))
                        .child(section("Your apps", move || shown(false), chosen))
                        .child(ui::bleed(ui::flat_group()).child(ui::switch_row(
                            ui::source_badge(Icon::Android, ui::Source::Apps, 30.0),
                            "Show system apps",
                            move || show_system.get(),
                            move |on| show_system.set(on),
                        )))
                        .child(when(
                            move || show_system.get(),
                            move || section("System apps", move || shown(true), chosen),
                        ))
                        .into_element(),
                })),
        ))
        .child(when(move || count() > 0, move || add_bar(apps, chosen)))
}

/// Lists the apps in the background.
fn load(apps: Signal<Apps>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let icons = crate::bridge::cache_dir().join("app-icons");
        let listing = blocking(move || dexdrop_net::apps::installed(&icons));
        spawn(async move {
            apps.set(match listing.await {
                Ok(Ok(list)) => Apps::Ready(
                    list.into_iter()
                        .map(|a| Listed {
                            apks: a.apks.clone(),
                            card: a.into(),
                        })
                        .collect(),
                ),
                Ok(Err(err)) => Apps::Failed(err),
                Err(_) => Apps::Failed("The apps could not be listed.".into()),
            });
        });
    }
    #[cfg(target_arch = "wasm32")]
    apps.set(Apps::Failed("Sending apps works on Android.".into()));
}

/// While the apps are read: "Your apps" as it will show, its count to
/// come, and app rows (icon, name, version line, tick) in the list's own
/// group, edge to edge on phones.
fn loading() -> impl IntoElement {
    ui::skeleton_of(
        "Loading apps",
        view()
            .test_id("apps-loading")
            .gap(px(space::S))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(ui::section("Your apps").flex_1())
                    .child(ui::bone(Some(48.0), 10.0, 5.0)),
            )
            .child(ui::bleed(ui::flat_group()).children(ui::skeleton_rows(
                ui::RowShape {
                    picture: 44.0,
                    picture_radius: 44.0 * 0.24,
                    min_h: ui::hit() + 16.0,
                    inset: space::L,
                    title: ui::size::BODY,
                    detail: ui::size::CAPTION,
                    tick: true,
                },
                8,
                Some(72.0),
            ))),
    )
}

/// APK files already on the phone, from the system's files.
fn apk_files() -> impl IntoElement {
    ui::bleed(ui::flat_group()).child(ui::nav_row(
        ui::source_badge(Icon::File, ui::Source::Files, 30.0),
        "APK files",
        "From your files",
        || {
            send::choose_apks();
            pop();
        },
    ))
}

fn search(query: Signal<String>) -> impl IntoElement {
    ui::search_bar(ui::search_field("Search apps", query))
}

/// A titled group of apps, each a row to tick.
fn section(
    title: &'static str,
    apps: impl Fn() -> Vec<Listed> + Copy + 'static,
    chosen: Signal<Vec<String>>,
) -> impl IntoElement {
    view()
        .gap(px(space::S))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(ui::section(title).flex_1())
                .child(muted(move || {
                    let n = apps().len();
                    if n == 1 {
                        "1 app".to_owned()
                    } else {
                        format!("{n} apps")
                    }
                })),
        )
        .child(when(
            move || apps().is_empty(),
            || muted("None").px(px(space::L)),
        ))
        .child(when(
            move || !apps().is_empty(),
            move || {
                let rows = computed(apps);
                // Virtualized (NSH lists): phones have hundreds of apps; only
                // the rows near the screen exist.
                ui::bleed(ui::flat_group()).child(
                    list(
                        move || rows.with(Vec::len),
                        move |at| {
                            app_row(move || rows.with(|r| r.get(at.index()).cloned()), chosen)
                        },
                    )
                    .keys(move || {
                        rows.with(|r| r.iter().map(|l| l.card.package.clone()).collect::<Vec<_>>())
                    })
                    .separator(|| ui::separator(72.0))
                    .estimated_item_size(px(68.0))
                    .viewport(ListViewport::Parent),
                )
            },
        ))
}

/// An app to tick. Reads `app` in every binding (no copy taken when the
/// row is made), so a recycled cell rebinds to its new app rather than
/// being built again (NSH's lists: rows bind once per recycle).
fn app_row(
    app: impl Fn() -> Option<Listed> + Copy + 'static,
    chosen: Signal<Vec<String>>,
) -> impl IntoElement {
    let package = move || app().map(|a| a.card.package).unwrap_or_default();
    let selected = move || {
        let p = package();
        chosen.with(|c| c.contains(&p))
    };
    let detail = move || {
        let Some(app) = app() else {
            return String::new();
        };
        let mut detail = vec![];
        if !app.card.version.is_empty() {
            detail.push(app.card.version.clone());
        }
        detail.push(format::bytes(app.card.size));
        if app.card.split {
            detail.push("Split APKs".into());
        }
        if app.card.updated > 0 {
            detail.push(format!(
                "Updated {}",
                crate::pages::history::ago(app.card.updated / 1000).to_lowercase()
            ));
        }
        detail.join(" · ")
    };
    let label = move || app().map(|a| a.card.label).unwrap_or_default();
    ui::pressable()
        .accessibility_label(move || Some(SharedString::from(label())))
        .selected(selected)
        .on_press(move || {
            let p = package();
            chosen.update(|c| {
                if let Some(i) = c.iter().position(|x| *x == p) {
                    c.remove(i);
                } else {
                    c.push(p);
                }
            })
        })
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::L))
        .py(px(space::S))
        .min_h(px(ui::hit() + 16.0))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.5)))
        .active(move |s| s.bg(move || theme().muted))
        .child(
            view()
                .size(px(44.0))
                .rounded(px(44.0 * 0.24))
                .overflow_hidden()
                .child(ui::file_badge("app.apk", 44.0))
                .child(
                    image(move || {
                        app()
                            .and_then(|a| a.card.icon)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    })
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(44.0))
                    .object_fit(nsh_core::ResizeMode::Contain),
                ),
        )
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(ui::body(label).number_of_lines(1))
                .child(
                    muted(detail)
                        .text_size(px(ui::size::CAPTION))
                        .number_of_lines(1),
                ),
        )
        .child(ui::tick(selected, ui::TickOn::Row))
}

/// "Add 3 apps": copies them as APKs into the selection, then back to
/// Send, where a card says so while they copy.
fn add_bar(apps: Signal<Apps>, chosen: Signal<Vec<String>>) -> impl IntoElement {
    view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || -> Length { px(ui::page_bottom(false)).into() })
        .on_layout(ui::foot_bar(None))
        .px(px(space::L))
        .pb(px(space::L))
        .items_center()
        .child(dynamic(move || {
            let n = chosen.with(|c| c.len());
            let label = if n == 1 {
                "Add 1 app".to_owned()
            } else {
                format!("Add {n} apps")
            };
            ui::icon_btn(Icon::Plus, label, Variant::Primary)
                .w_full()
                .max_w(px(420.0))
                .on_press(move || {
                    let picked: Vec<Listed> = apps.with_untracked(|a| match a {
                        Apps::Ready(list) => {
                            let chosen = chosen.get_untracked();
                            list.iter()
                                .filter(|l| chosen.contains(&l.card.package))
                                .cloned()
                                .collect()
                        }
                        _ => Vec::new(),
                    });
                    send::add_apps(picked.into_iter().map(|l| (l.card, l.apks)).collect());
                    pop();
                })
        }))
}

/// Remembers what a staged APK installs, so lists show the app.
pub fn remember(path: PathBuf, card: AppCard) {
    app_cards().update(|c| {
        c.0.insert(path, Some(card));
    });
}
