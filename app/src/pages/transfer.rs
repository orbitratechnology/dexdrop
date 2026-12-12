//! A transfer's progress (FR-050 – FR-056), and the sheet that asks before
//! anything is received (FR-040 – FR-043).

use dexdrop_core::{
    api::{Command, IncomingRequest, TransferSnapshot, TransferState},
    format,
    naming::ConflictPolicy,
    protocol::TransferId,
    store::Direction,
};
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_extra::share::{ShareRequest, show as share};

use crate::state::engine;
use crate::ui::Edge as _;
use crate::{
    bridge,
    pages::body,
    state::{Route, desktop_platform, reset_to, toast},
    ui::{self, Icon, Tone, Variant, muted, space},
};

pub fn tone_of(state: &TransferState) -> Tone {
    match state {
        TransferState::Completed => Tone::Success,
        TransferState::CompletedWithIssues
        | TransferState::Interrupted { .. }
        | TransferState::Paused { .. } => Tone::Warning,
        TransferState::Failed(_) | TransferState::Declined(_) => Tone::Danger,
        TransferState::Cancelled { .. } => Tone::Neutral,
        _ => Tone::Accent,
    }
}

/// The icon and tone of how a transfer ended.
pub fn mark(state: &TransferState) -> (Icon, Tone) {
    match state {
        TransferState::Completed => (Icon::Check, Tone::Success),
        TransferState::CompletedWithIssues => (Icon::Alert, Tone::Warning),
        TransferState::Failed(_) => (Icon::Alert, Tone::Danger),
        _ => (Icon::X, Tone::Neutral),
    }
}

pub fn short_state(state: &TransferState) -> &'static str {
    match state {
        TransferState::Preparing => "Preparing",
        TransferState::Connecting => "Connecting",
        TransferState::Waiting => "Waiting for an answer",
        TransferState::Requested => "Needs your answer",
        TransferState::Transferring => "Transferring",
        TransferState::Paused { .. } => "Paused",
        TransferState::Interrupted { .. } => "Reconnecting",
        TransferState::Completed => "Done",
        TransferState::CompletedWithIssues => "Done with issues",
        TransferState::Declined(_) => "Declined",
        TransferState::Cancelled { .. } => "Cancelled",
        TransferState::Failed(_) => "Failed",
    }
}

/// The keyboard on a transfer's page, while it is the page showing:
/// Space pauses or resumes, O opens what came in (the file, or the folder
/// of several on a computer).
fn keys(id: TransferId, s: impl Fn() -> TransferSnapshot + Copy + 'static) {
    // Its saved files, read when O is pressed, not kept up to date.
    let whole = move || find(Some(id)).unwrap_or_default();
    let mine = crate::state::tab_untracked();
    let here = move || {
        crate::state::showing(mine, |r| match r {
            Route::Transfer(Some(x)) => *x == id,
            Route::Transfer(None) => find(None).is_some_and(|t| t.id == id),
            _ => false,
        })
    };
    on_key("space", move |_| {
        if !here() {
            return;
        }
        let t = s();
        if t.can_pause() {
            bridge::send(Command::Pause(id));
        } else if t.can_resume() && !t.state.is_finished() {
            bridge::send(Command::Resume(id));
        }
    });
    on_key("o", move |_| {
        if !here() {
            return;
        }
        let t = whole();
        if t.direction != Direction::Incoming || !t.state.is_finished() {
            return;
        }
        match (t.saved_files.as_slice(), t.saved_to) {
            ([one], _) => crate::files::open(one.clone()),
            (_, Some(dir)) if desktop_platform() => {
                let shown = reveal_path(dir);
                spawn(async move {
                    let _ = shown.await;
                });
            }
            ([first, ..], _) => crate::files::open(first.clone()),
            _ => {}
        }
    });
}

/// One line about a transfer: progress and speed, or how it ended.
pub fn one_line(t: &TransferSnapshot) -> String {
    match &t.state {
        TransferState::Transferring => {
            let mut line = format!(
                "{} of {}",
                format::bytes(t.bytes_done),
                format::bytes(t.total_bytes)
            );
            if let Some(eta) = t.eta {
                line += &format!(" · {} left", format::duration(eta));
            }
            line
        }
        TransferState::Interrupted {
            retrying: false, ..
        } => "Interrupted".to_owned(),
        TransferState::Completed => {
            let mut line = format!(
                "{} · {}",
                format::item_count(t.files, t.folders),
                format::bytes(t.total_bytes)
            );
            if let Some(rate) = t.average_rate {
                line += &format!(" · {}", format::rate(rate));
            }
            line
        }
        TransferState::Failed(why) => crate::errors::plain(why, "The transfer stopped. Try again."),
        TransferState::Declined(why) => crate::errors::plain(why, "The other device declined."),
        TransferState::Interrupted { reason, .. } => {
            crate::errors::plain(reason, "The transfer was interrupted. Resume it to go on.")
        }
        state => short_state(state).to_owned(),
    }
}

/// The transfer a route shows: by id, or the newest outgoing one.
fn find(id: Option<TransferId>) -> Option<TransferSnapshot> {
    engine::transfers().with(|engine::Transfers(transfers)| match id {
        Some(id) => transfers.iter().find(|t| t.id == id).cloned(),
        None => transfers
            .iter()
            .find(|t| t.direction == Direction::Outgoing)
            .cloned(),
    })
}

/// Transfer `id` without its lists, as one memo: a page's many bindings
/// read it on every progress update, and copying the whole snapshot (up to
/// a hundred files) in each of them was most of an update's cost.
fn light(id: TransferId) -> Memo<TransferSnapshot> {
    computed(move || {
        engine::transfers().with(|engine::Transfers(transfers)| {
            transfers
                .iter()
                .find(|t| t.id == id)
                .map(TransferSnapshot::without_lists)
                .unwrap_or_default()
        })
    })
}

/// One of transfer `id`'s lists, as a memo: it changes when the list does,
/// not on every progress update.
fn listed<T: Clone + PartialEq + Default + 'static>(
    id: TransferId,
    of: fn(&TransferSnapshot) -> T,
) -> Memo<T> {
    computed(move || {
        engine::transfers().with(|engine::Transfers(transfers)| {
            transfers
                .iter()
                .find(|t| t.id == id)
                .map(of)
                .unwrap_or_default()
        })
    })
}

pub fn title(id: Option<TransferId>) -> SharedString {
    let incoming = find(id).is_some_and(|t| t.direction == Direction::Incoming);
    let done = find(id).is_some_and(|t| t.state == TransferState::Completed);
    match (incoming, done) {
        (true, true) => "Received".into(),
        (true, false) => "Receiving".into(),
        (false, true) => "Sent".into(),
        (false, false) => "Sending".into(),
    }
}

pub fn page(id: Option<TransferId>) -> impl IntoElement {
    // What to show, rebuilt only when that changes (not on every byte): the
    // transfer, or, for the latest send to several devices, all of them.
    let shown = computed(move || {
        let first = find(id)?;
        let group = first.group.filter(|g| id.is_none() && group_size(*g) > 1);
        Some(match group {
            Some(g) => Shown::Group(g),
            None => Shown::One(first.id),
        })
    });
    body(dynamic(move || match shown.get() {
        None => ui::empty(ui::Art::Waiting, "Getting ready…").into_element(),
        Some(Shown::One(id)) => one(id).into_element(),
        Some(Shown::Group(g)) => group_progress(g).into_element(),
    }))
}

/// iOS: the transfer's actions in the navigation bar, UIKit's own buttons
/// (ADR-023): Pause or Resume (Retry), and More with Stop. The page keeps
/// its own controls too, in thumb reach.
pub fn header_items(id: Option<TransferId>) -> Vec<nsh_core::element::header::HeaderItem> {
    use nsh_core::element::{desktop::MenuItem, header::HeaderItem};
    let Some(t) = find(id) else {
        return Vec::new();
    };
    let tid = t.id;
    let mut items = Vec::new();
    if t.can_cancel() {
        items.push(
            HeaderItem::symbol("ellipsis.circle")
                .label("More")
                .key("transfer-more")
                .menu([MenuItem::new("Stop Transfer")
                    .destructive(true)
                    .on_select(move || {
                        ui::confirm(
                            "Stop this transfer?",
                            "What has arrived so far stays; the rest is not sent.",
                            "Stop",
                            move || bridge::send(Command::Cancel(tid)),
                        )
                    })]),
        );
    }
    if t.can_pause() {
        items.push(
            HeaderItem::symbol("pause.fill")
                .label("Pause")
                .key("transfer-pause")
                .on_press(move || bridge::send(Command::Pause(tid))),
        );
    } else if t.can_resume() {
        let label = match t.state {
            TransferState::Failed(_) | TransferState::Interrupted { .. } => "Retry",
            _ => "Resume",
        };
        items.push(
            HeaderItem::symbol("play.fill")
                .label(label)
                .key("transfer-resume")
                .on_press(move || bridge::send(Command::Resume(tid))),
        );
    }
    items
}

/// One transfer: one that waits to be dialed and was not opened yet, its
/// invitation; else its progress.
fn one(id: TransferId) -> impl IntoElement {
    // A direct link started here ends when the page goes (the engine keeps
    // it while a transfer runs over it).
    cleanup(|| bridge::send(Command::StopDirectLink));
    let invitation = computed(move || find(Some(id)).and_then(|t| t.browser_invitation));
    dynamic(move || match invitation.get() {
        Some(text) => browser_invitation(id, text).into_element(),
        None => progress(id).into_element(),
    })
}

/// What to do with a waiting transfer's invitation, in a line or two: on a
/// device, take it on Receive; in a browser, scan it with a phone's camera
/// (only when it carries this device's relay, which a browser needs).
pub fn invitation_help(for_browser_too: bool) -> &'static str {
    if for_browser_too {
        "Scan it in DexDrop's Receive, or with a phone's camera to open it in a browser. \
         Works once, for 10 minutes."
    } else {
        "Scan it in DexDrop's Receive on the other device. Works once, for 10 minutes."
    }
}

/// A transfer that waits to be dialed (ADR-012, ADR-011 phase 5): the
/// invitation a device takes on Receive or a browser opens on DexDrop's
/// web page, on this device's pass, copied or scanned, until one does. Not
/// on the same Wi-Fi as the other device, this one can host a direct link,
/// which the invitation then carries.
fn browser_invitation(id: TransferId, text: String) -> impl IntoElement {
    let link = dexdrop_core::invitation::link(&text);
    // A phone's camera opens the page from the code; the apps read the
    // invitation in it.
    let qr = dexdrop_core::invitation::qr_matrix(&link);
    let copied = text.clone();
    // A phone held to this one reads this invitation (Android), as an
    // iPhone does to take the files on Receive.
    crate::pages::tap::offer(text.clone());
    let for_browser_too = dexdrop_core::invitation::Invitation::decode(&text, 0)
        .is_ok_and(|inv| inv.remote.is_some_and(|r| r.relay.is_some()));
    let side = crate::pages::receive::qr_side();
    view()
        .items_center()
        .gap(px(space::L))
        .child(
            crate::pages::receive::my_pass(
                crate::pages::receive::status_line(
                    ui::spinner(12.0),
                    "Waiting for it to be opened…",
                )
                .test_id("browser-waiting"),
                view()
                    .self_stretch()
                    .items_center()
                    .gap(px(space::M))
                    .child(match qr {
                        Some((width, modules)) => ui::qr(width, modules, side).into_element(),
                        None => view().into_element(),
                    })
                    .child(
                        muted(invitation_help(for_browser_too))
                            .text_size(px(ui::size::SMALL))
                            .w_full()
                            .text_center(),
                    )
                    // A phone held to this one reads the invitation (Android).
                    .child(crate::pages::tap::share_line()),
            )
            .test_id("browser-invitation"),
        )
        .child({
            // The link only once a browser can open it (with this device's
            // relay); the invitation is then the second way.
            let mut actions = Vec::new();
            if for_browser_too {
                actions.push(
                    ui::icon_action(Icon::Link, "Copy browser link", Variant::Primary)
                        .test_id("copy-browser-link")
                        .on_press(move || crate::state::copy(link.clone(), "Link copied."))
                        .into_element(),
                );
            }
            actions.push(
                ui::icon_action(
                    Icon::Copy,
                    "Copy invitation",
                    if for_browser_too {
                        Variant::Plain
                    } else {
                        Variant::Primary
                    },
                )
                .test_id("copy-browser-invitation")
                .on_press(move || crate::state::copy(copied.clone(), "Invitation copied."))
                .into_element(),
            );
            ui::icon_row(actions)
        })
        .child(crate::pages::receive::link_options())
        .child(
            ui::btn("Cancel", Variant::Plain)
                .test_id("cancel-browser")
                .on_press(move || bridge::send(Command::Cancel(id))),
        )
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    One(TransferId),
    Group(TransferId),
}

fn group_size(group: TransferId) -> usize {
    engine::transfers().with(|engine::Transfers(transfers)| {
        transfers.iter().filter(|t| t.group == Some(group)).count()
    })
}

fn in_group(group: TransferId) -> Vec<TransferSnapshot> {
    engine::transfers().with(|engine::Transfers(transfers)| {
        transfers
            .iter()
            .filter(|t| t.group == Some(group))
            .cloned()
            .collect()
    })
}

/// The same files going to several devices, as Home's radar shows them:
/// the files in the middle, each device on the ring with its own progress
/// around its avatar, how far all of them have gone along the edge. Under
/// it the figures (devices reached, size, speed), then each device's row
/// (a tap for its details, Pause or Cancel), then Pause all or Resume all.
fn group_progress(group: TransferId) -> impl IntoElement {
    let all = move || in_group(group);
    let overall = move || {
        let all = all();
        let total: u64 = all.iter().map(|t| t.total_bytes).sum();
        let done: u64 = all.iter().map(|t| t.bytes_done).sum();
        if total == 0 {
            0.0
        } else {
            done as f64 / total as f64
        }
    };
    let summary = move || {
        let all = all();
        let sent = all
            .iter()
            .filter(|t| t.state == TransferState::Completed)
            .count();
        format!("Sent to {sent} of {}", all.len())
    };
    let moving = move || {
        all().iter().any(|t| {
            matches!(
                t.state,
                TransferState::Transferring | TransferState::Connecting
            )
        })
    };
    let can_pause = move || all().iter().any(|t| t.can_pause());
    let can_resume = move || {
        all()
            .iter()
            .any(|t| t.can_resume() && !t.state.is_finished())
    };
    let side = ui::radar_side();
    let ids = move || all().iter().map(|t| t.id).collect::<Vec<_>>();
    view()
        .gap(px(space::L))
        .pt(px(space::M))
        .items_center()
        .child(ui::radar_field(
            side,
            moving,
            // The files, going out.
            view()
                .size(px(64.0))
                .rounded(px(ui::radius::FULL))
                .items_center()
                .justify_center()
                .bg_linear(nsh_core::prelude::deg(135.0))
                .gradient_from(ui::primary_from)
                .gradient_to(ui::primary_to)
                .shadow_md()
                .accessible(false)
                .child(ui::icon(Icon::Paperplane, 28.0, move || {
                    theme().primary_foreground
                })),
            view()
                .size_full()
                .child(ui::edge_progress(side, "All devices", overall))
                .child(each(
                    all,
                    |t: &TransferSnapshot| t.id,
                    move |t, _| {
                        let id = t.with_untracked(|t| t.id);
                        let orbit = move || {
                            let ids = ids();
                            let i = ids.iter().position(|x| *x == id)?;
                            Some(ui::Orbit {
                                ring: 1,
                                angle: ui::spread(1, i, ids.len()),
                            })
                        };
                        ui::orbiting(side, ui::ORBITER + 8.0, orbit, group_orbiter(t))
                    },
                )),
        ))
        .child(
            ui::title(summary)
                .text_center()
                .w_full()
                .test_id("group-summary"),
        )
        .child(ui::stats(vec![
            (
                "Devices",
                Box::new(move || {
                    let all = all();
                    let sent = all
                        .iter()
                        .filter(|t| t.state == TransferState::Completed)
                        .count();
                    format!("{sent}/{}", all.len())
                }),
            ),
            (
                "Size",
                Box::new(move || {
                    // The same files to each: one device's size.
                    let size = all().first().map_or(0, |t| t.total_bytes);
                    dexdrop_core::format::bytes(size)
                }),
            ),
            (
                "Speed",
                Box::new(move || {
                    let rate: f64 = all().iter().filter_map(|t| t.rate).sum();
                    if rate > 0.0 {
                        dexdrop_core::format::rate(rate)
                    } else {
                        "—".to_owned()
                    }
                }),
            ),
        ]))
        .child(ui::bleed(ui::group()).self_stretch().child(each(
            all,
            |t: &TransferSnapshot| t.id,
            |t, i| {
                view()
                    .child(when(move || i.get() > 0, || ui::separator(68.0)))
                    .child(group_row(t))
            },
        )))
        .child(
            view()
                .flex_row()
                .justify_center()
                .gap(px(space::M))
                .child(when(can_pause, move || {
                    ui::icon_btn(Icon::Pause, "Pause all", Variant::Secondary)
                        .test_id("pause-all")
                        .on_press(move || {
                            for t in all().into_iter().filter(|t| t.can_pause()) {
                                bridge::send(Command::Pause(t.id));
                            }
                        })
                }))
                .child(when(can_resume, move || {
                    ui::icon_btn(Icon::Play, "Resume all", Variant::Primary)
                        .test_id("resume-all")
                        .on_press(move || {
                            for t in all()
                                .into_iter()
                                .filter(|t| t.can_resume() && !t.state.is_finished())
                            {
                                bridge::send(Command::Resume(t.id));
                            }
                        })
                })),
        )
}

/// What marks a device of a group on the radar: arrived, or stopped short.
fn group_mark(state: &TransferState) -> Option<(Icon, Tone)> {
    match state {
        TransferState::Completed => Some((Icon::Check, Tone::Success)),
        TransferState::Failed(_) | TransferState::Declined(_) | TransferState::Cancelled { .. } => {
            Some((Icon::X, Tone::Danger))
        }
        _ => None,
    }
}

/// A device of a group on the radar: its avatar in its own progress.
fn group_orbiter(t: ReadSignal<TransferSnapshot>) -> impl IntoElement {
    ui::orbiter_progress(
        ui::avatar(
            move || t.with(|t| t.peer_name.clone()),
            move || t.with(|t| t.peer_platform.clone()),
            move || t.with(|t| t.peer_avatar.clone()),
            ui::ORBITER - 6.0,
        ),
        move || t.with(|t| t.progress()),
        move || t.with(|t| group_mark(&t.state)),
    )
    .test_id("group-device")
}

/// One device of a group: its avatar, name, state and progress.
fn group_row(t: ReadSignal<TransferSnapshot>) -> impl IntoElement {
    let line = move || {
        t.with(|t| match t.state {
            TransferState::Transferring => format!(
                "{}% · {}",
                (t.progress() * 100.0).floor(),
                t.rate.map(dexdrop_core::format::rate).unwrap_or_default()
            ),
            ref other => short_state(other).to_owned(),
        })
    };
    ui::pressable()
        .accessibility_label(move || {
            Some(SharedString::from(t.with(|t| {
                format!("{}, {}", t.peer_name, short_state(&t.state))
            })))
        })
        .on_press(move || crate::state::push(Route::Transfer(Some(t.with_untracked(|t| t.id)))))
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::L))
        .py(px(space::M))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.5)))
        .active(move |s| s.bg(move || theme().muted))
        .child(ui::avatar(
            move || t.with(|t| t.peer_name.clone()),
            move || t.with(|t| t.peer_platform.clone()),
            move || t.with(|t| t.peer_avatar.clone()),
            40.0,
        ))
        .child(
            view()
                .flex_1()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .justify_between()
                        .gap(px(space::S))
                        .child(
                            ui::body(move || t.with(|t| t.peer_name.clone()))
                                .font_weight(FontWeight::MEDIUM)
                                .number_of_lines(1)
                                .flex_shrink(1.0),
                        )
                        .child(muted(line).number_of_lines(1)),
                )
                .child(
                    ui::progress(move || t.with(|t| t.progress()), false).accessibility_label(
                        move || Some(SharedString::from(t.with(|t| t.peer_name.clone()))),
                    ),
                ),
        )
}

fn progress(id: TransferId) -> impl IntoElement {
    let snapshot = light(id);
    let s = move || snapshot.get();
    let failures = listed(id, |t| t.failures.clone());
    let items = listed(id, |t| t.items.clone());
    let saved = listed(id, |t| t.saved_files.clone());
    let files = listed(id, |t| t.files);
    keys(id, s);
    let done = move || s().state == TransferState::Completed;
    let finished = move || s().state.is_finished();
    // Screen readers hear each change of state (paused, reconnecting, done,
    // failed), never every byte (PRD 7.7).
    let last = std::cell::Cell::new(None::<&'static str>);
    effect(move || {
        let now = short_state(&s().state);
        if let Some(before) = last.replace(Some(now))
            && before != now
        {
            announce_for_accessibility(format!("{}: {now}", s().label));
        }
    });
    let outcome = computed(move || (done(), matches!(s().state, TransferState::Failed(_))));
    // Smaller on short screens, so the actions stay in view.
    let ring = if nsh_core::element::window().height.0 < 720.0 {
        168.0
    } else {
        220.0
    };
    view()
        .items_center()
        .gap(px(space::XL))
        .pt(px(space::L))
        .child(
            view()
                .size(px(ring))
                .items_center()
                .justify_center()
                .child(
                    ui::progress_ring(move || s().progress(), move || tone_of(&s().state), ring)
                        .absolute(),
                )
                // Only the outcome selects what shows (progress ticks do
                // not), so the result comes once. The percentage and the
                // result are one shared pair (docs/animation, "Shared
                // elements"), each a row across the ring centered in it:
                // the result fades in rising from where the number was,
                // which fades out (NSH moves a pair only when its two
                // frames differ: their heights do).
                .child(dynamic(move || {
                    let (finished, failed) = outcome.get();
                    let centre = |end| {
                        ui::shared_bounds(
                            format!("transfer-centre-{}", dexdrop_core::hex(&id)),
                            end,
                        )
                        .self_stretch()
                        .items_center()
                    };
                    if finished || failed {
                        centre("outcome")
                            .test_id("transfer-outcome")
                            // The outcome's illustration, filling the ring.
                            .child(ui::art(
                                if failed {
                                    ui::Art::Failed
                                } else {
                                    ui::Art::Done
                                },
                                ring * 0.92,
                            ))
                            .into_element()
                    } else {
                        centre("percent")
                            .test_id("transfer-percent")
                            .child(
                                text(move || format!("{}%", (s().progress() * 100.0).floor()))
                                    // Digits of one width: the number does
                                    // not jitter as it climbs (docs/text).
                                    .tabular_nums()
                                    .text_size(px(ui::size::FIGURE))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                muted(move || s().rate.map(format::rate).unwrap_or_default())
                                    .tabular_nums(),
                            )
                            .into_element()
                    }
                })),
        )
        .child(
            view()
                .items_center()
                .gap(px(space::XS))
                .child(
                    ui::title(move || s().label)
                        .number_of_lines(2)
                        .text_center()
                        .w_full(),
                )
                .child(
                    ui::pill(move || short_state(&s().state), move || tone_of(&s().state))
                        .self_center(),
                )
                // Detail the pill does not say: bytes and time, or why it ended.
                .child(when(
                    move || one_line(&s()) != short_state(&s().state),
                    move || muted(move || one_line(&s())).text_center().w_full(),
                )),
        )
        .child(peer_card(s))
        .child(dynamic(move || {
            let failures = failures.get();
            (!failures.is_empty()).then(|| {
                ui::tile().self_stretch().gap(px(space::XS)).children(
                    failures.into_iter().take(5).map(|(path, why)| {
                        muted(format!("{path}: {why}")).text_color(move || theme().destructive)
                    }),
                )
            })
        }))
        .child(controls(id, s))
        // Below the controls: shown a few seconds into a transfer, it must
        // not move Pause and Stop as a finger reaches for them (run 121's
        // emulator tapped where Pause had been and hit the tab bar).
        .child(when(
            move || slow_nearby(&s()),
            || {
                view()
                    .test_id("slow-link")
                    .self_stretch()
                    .flex_row()
                    .gap(px(space::S))
                    .px(px(space::XS))
                    .child(ui::icon(Icon::Wifi, 16.0, move || {
                        ui::tone_color(Tone::Warning)
                    }))
                    .child(
                        muted(
                            "This Wi-Fi is slow. Both devices on 5 GHz Wi-Fi, nearer the \
                             router, or on a cable go faster.",
                        )
                        .flex_1(),
                    )
            },
        ))
        .child(when(finished, move || after(s, items, saved)))
        .child(file_section(items, files))
}

/// The transfer's files, photos previewed: outgoing from the start,
/// incoming once saved. Rebuilt only when the list changes, not on every
/// progress update.
fn file_section(
    items: Memo<Vec<dexdrop_core::store::FileItem>>,
    files: Memo<u64>,
) -> impl IntoElement {
    dynamic(move || {
        let items = items.get();
        (!items.is_empty()).then(|| {
            let total = files.get().max(items.len() as u64);
            view()
                .self_stretch()
                .gap(px(space::S))
                .child(ui::section(if total == 1 { "File" } else { "Files" }))
                .child(crate::files::group(items, total))
        })
    })
}

/// Who is on the other end, and the number both screens show.
fn peer_card(s: impl Fn() -> TransferSnapshot + Copy + 'static) -> impl IntoElement {
    let name = move || {
        let n = s().peer_name;
        if n.is_empty() { "…".to_owned() } else { n }
    };
    let platform = move || s().peer_platform;
    let route = computed(move || s().route);
    ui::tile()
        .self_stretch()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .child(ui::avatar(name, platform, move || s().peer_avatar, 44.0))
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(muted(move || {
                    if s().direction == Direction::Outgoing {
                        "To".to_owned()
                    } else {
                        "From".to_owned()
                    }
                }))
                .child(ui::strong(name).number_of_lines(1))
                // How the data goes; a relay is always said (PRD 9.5). Only
                // the route selects it, not each progress tick.
                .child(dynamic(move || {
                    route.get().map(|route| {
                        let (words, i) = ui::route_label(route);
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .child(ui::icon(i, 13.0, move || theme().muted_foreground))
                            .child(muted(words).text_size(px(ui::size::CAPTION)))
                    })
                })),
        )
        .child(when(
            move || s().sas.is_some() && !s().state.is_finished(),
            move || {
                view().items_end().child(muted("Check")).child(
                    text(move || s().sas.unwrap_or_default())
                        .text_size(px(ui::size::HEADING))
                        .font_weight(FontWeight::BOLD)
                        .letter_spacing(px(1.0))
                        .text_color(move || theme().foreground)
                        .label(move || {
                            format!("Verification number {}", s().sas.unwrap_or_default())
                        }),
                )
            },
        ))
}

/// Below this, a transfer between devices on one network is slow for Wi-Fi
/// (2.4 GHz, far from the router, a busy network): 5 MB/s.
pub const SLOW_NEARBY: f64 = 5_000_000.0;

/// A transfer on this network moving slowly once its rate is steady (the
/// time left is known), with enough left that it is worth saying.
pub fn slow_nearby(t: &TransferSnapshot) -> bool {
    t.state == TransferState::Transferring
        && t.route == Some(dexdrop_core::api::Route::Nearby)
        && t.eta.is_some_and(|left| left >= 10)
        && t.rate.is_some_and(|r| r < SLOW_NEARBY)
}

/// Pause, resume, cancel.
fn controls(id: TransferId, s: impl Fn() -> TransferSnapshot + Copy + 'static) -> impl IntoElement {
    view()
        .flex_row()
        .justify_center()
        .gap(px(space::XL))
        .style_when(ui::large_text, |s| {
            s.flex_col().items_center().gap(px(space::M))
        })
        .child(when(
            move || s().can_pause(),
            move || {
                control(Icon::Pause, "Pause", Variant::Secondary, move || {
                    bridge::send(Command::Pause(id))
                })
            },
        ))
        .child(when(
            move || s().can_resume(),
            move || {
                let label = match s().state {
                    TransferState::Failed(_) | TransferState::Interrupted { .. } => "Retry",
                    _ => "Resume",
                };
                control(Icon::Play, label, Variant::Primary, move || {
                    bridge::send(Command::Resume(id))
                })
            },
        ))
        .child(when(
            move || s().can_cancel(),
            move || {
                control(Icon::X, "Stop", Variant::Destructive, move || {
                    ui::confirm(
                        "Stop this transfer?",
                        "What has arrived so far stays; the rest is not sent.",
                        "Stop",
                        move || bridge::send(Command::Cancel(id)),
                    )
                })
            },
        ))
}

fn control(
    i: Icon,
    label: &'static str,
    variant: Variant,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    // Pause and Resume take each other's place: the new one grows in
    // (a glyph swap; at once with reduced motion).
    let swap = motion().entering(MotionPreset::ZoomIn);
    ui::captioned_btn(i, label, variant)
        .bind_motion(&swap)
        .test_id(&label.to_ascii_lowercase())
        .on_press(on_press)
}

/// After a transfer: share or show what came in, and leave.
/// The one small text file a finished incoming transfer brought (text sent
/// from another device's Send › Text, FR-037), to copy.
#[cfg(test)]
fn received_text(t: &TransferSnapshot) -> Option<std::path::PathBuf> {
    if t.direction != Direction::Incoming || t.state != TransferState::Completed {
        return None;
    }
    text_to_copy(&t.saved_files)
}

/// The one small text file among `saved`, to copy. Reads its size: called
/// when the saved files change, not on every update.
fn text_to_copy(saved: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    let [file] = saved else {
        return None;
    };
    let text = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("txt"));
    let small = std::fs::metadata(file).is_ok_and(|m| m.len() <= TEXT_TO_COPY);
    (text && small).then(|| file.clone())
}

/// The largest text file offered to copy: 1 MiB.
const TEXT_TO_COPY: u64 = 1 << 20;

/// Puts a received text file's words on the clipboard.
fn copy_text(path: std::path::PathBuf) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let read = blocking(move || std::fs::read_to_string(path));
        spawn(async move {
            match read.await {
                Ok(Ok(text)) => crate::state::copy(text, "Text copied."),
                _ => toast(
                    dexdrop_core::api::NoticeKind::Error,
                    "Could not read the text.",
                ),
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    let _ = path;
}

fn after(
    s: impl Fn() -> TransferSnapshot + Copy + 'static,
    items: Memo<Vec<dexdrop_core::store::FileItem>>,
    saved: Memo<Vec<std::path::PathBuf>>,
) -> impl IntoElement {
    // Disk reads (a file's size, whether a video is still there) when the
    // lists change, never on a progress update.
    let received = computed(move || {
        let t = s();
        t.direction == Direction::Incoming && t.state == TransferState::Completed
    });
    let text = computed(move || {
        if received.get() {
            saved.with(|f| text_to_copy(f))
        } else {
            None
        }
    });
    let video = computed(move || {
        items.with(|items| {
            items
                .iter()
                .filter(|i| crate::files::is_video(i.name()))
                .find_map(|i| i.local.clone().filter(|p| p.exists()))
        })
    });
    let first_video = move || video.get();
    view()
        .self_stretch()
        .gap(px(space::S))
        .child(when(
            move || text.with(Option::is_some),
            move || {
                ui::icon_btn(Icon::Copy, "Copy text", Variant::Primary)
                    .test_id("copy-text")
                    .on_press(move || {
                        if let Some(path) = text.get_untracked() {
                            copy_text(path);
                        }
                    })
            },
        ))
        .child(when(
            move || first_video().is_some(),
            move || {
                ui::icon_btn(Icon::Play, "Play video", Variant::Primary).on_press(move || {
                    if let Some(path) = first_video() {
                        crate::files::open(path);
                    }
                })
            },
        ))
        .child(when(
            move || {
                !desktop_platform()
                    && s().direction == Direction::Incoming
                    && saved.with(|f| !f.is_empty())
            },
            move || {
                ui::icon_btn(Icon::Share, "Share or save", Variant::Primary).on_press(move || {
                    let mut request = ShareRequest::new().title(s().label);
                    for file in saved.get_untracked() {
                        request = request.file(file);
                    }
                    let shared = share(request);
                    spawn(async move {
                        if let Err(err) = shared.await {
                            toast(
                                dexdrop_core::api::NoticeKind::Error,
                                format!("Could not share: {}", err.message),
                            );
                        }
                    });
                })
            },
        ))
        .child(when(
            move || {
                desktop_platform()
                    && s().direction == Direction::Incoming
                    && s().state == TransferState::Completed
            },
            move || {
                ui::icon_btn(Icon::Folder, "Show in folder", Variant::Primary).on_press(move || {
                    if let Some(dir) = s().saved_to {
                        let shown = reveal_path(dir);
                        spawn(async move {
                            let _ = shown.await;
                        });
                    }
                })
            },
        ))
        .child(
            ui::icon_btn(Icon::Check, "Done", Variant::Secondary)
                .test_id("done")
                .on_press(|| crate::state::reset_to(Route::Root)),
        )
}

// ---------------------------------------------------------------- requests

/// The first request waiting for an answer, in a sheet over whatever is on
/// screen. Only which request is first selects the sheet's content, so the
/// model's other changes (progress, peers) leave it and the user's choices
/// in it (trust, conflicts, options) alone. Escape and back decline it.
pub fn request_overlay() -> impl IntoElement {
    let shown = computed(move || {
        engine::requests().with(|engine::Requests(requests)| requests.first().map(|r| r.id))
    });
    ui::sheet(
        "Incoming files",
        move || shown.get().is_some(),
        move || {
            if let Some(id) = shown.get_untracked() {
                decline(id);
            }
        },
        dynamic(move || {
            let id = shown.get()?;
            engine::requests()
                .with_untracked(|engine::Requests(requests)| {
                    requests.iter().find(|r| r.id == id).cloned()
                })
                .map(request_sheet)
        }),
    )
}

/// Says no to request `id`.
fn decline(id: TransferId) {
    bridge::send(Command::Respond {
        id,
        accept: false,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
}

fn request_sheet(r: IncomingRequest) -> impl IntoElement {
    let id = r.id;
    // On unless switched off: the device's next transfers then arrive
    // without asking (Settings can turn that off for all devices).
    let trust = signal(!r.trusted);
    let conflict = signal(ConflictPolicy::KeepBoth);
    let options = signal(false);
    let respond = move |accept: bool| {
        bridge::send(Command::Respond {
            id,
            accept,
            trust: trust.get_untracked(),
            conflict: conflict.get_untracked(),
        });
        if accept {
            // The progress takes over this tab: whatever led here (the
            // Receive page, with its code) is done, and "Done" goes home.
            reset_to(Route::Transfer(Some(id)));
        }
    };
    let accept = move || {
        if conflict.get_untracked() == ConflictPolicy::Replace {
            // Replacing files is destructive: confirm explicitly (FR-043).
            ui::confirm(
                "Replace existing files?",
                "Files with the same names will be overwritten.",
                "Replace",
                move || respond(true),
            );
        } else {
            respond(true);
        }
    };
    let name = r.peer_name.clone();
    let field = move |f: fn(&IncomingRequest) -> String| {
        move || {
            engine::requests().with(|engine::Requests(requests)| {
                requests
                    .iter()
                    .find(|x| x.id == id)
                    .map(f)
                    .unwrap_or_default()
            })
        }
    };
    let (n1, p1, a1) = (
        field(|r| r.peer_name.clone()),
        field(|r| r.peer_platform.clone()),
        move || {
            engine::requests().with(|engine::Requests(requests)| {
                requests
                    .iter()
                    .find(|x| x.id == id)
                    .and_then(|r| r.peer_avatar.clone())
            })
        },
    );
    let enough = r.enough_space();
    // A browser on the local network (ADR-029): no device key, so no number
    // to compare and nothing to trust.
    let browser = r.route == dexdrop_core::api::Route::LocalBrowser;
    let trusted = r.trusted || browser;
    view()
        .w_full()
        .max_w(px(520.0))
        .p(px(space::XL))
        .pb(px(if ui::mobile() { 40.0 } else { space::XL }))
        .gap(px(space::L))
        .rounded_t(px(ui::radius::xxl()))
        .rounded_b(px(if ui::mobile() { 0.0 } else { ui::radius::xxl() }))
        .mb(px(if ui::mobile() { 0.0 } else { space::XL }))
        .bg(move || theme().card)
        .shadow_lg()
        .edge()
        .child(
            view()
                .items_center()
                .gap(px(space::S))
                .child(ui::avatar(n1, p1, a1, 72.0))
                .child(ui::title(name.clone()).text_center().w_full())
                .child(
                    muted(format!(
                        "wants to send {} · {}",
                        request_counted(&r),
                        // "6.47 kB" stays on one line.
                        format::bytes(r.total_bytes).replace(' ', "\u{a0}")
                    ))
                    .text_center()
                    .w_full(),
                )
                // Where it goes, before accepting (FR-041).
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .child(ui::icon(Icon::Folder, 14.0, move || {
                            theme().muted_foreground
                        }))
                        .child(
                            muted(crate::pages::settings::saves_to())
                                .text_size(px(ui::size::CAPTION)),
                        ),
                ),
        )
        // What comes: one item highlighted, several as a list.
        .child(offered(&r))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap(px(space::S))
                .child(when(
                    move || trusted,
                    || ui::pill("Trusted", || Tone::Success),
                ))
                .child(when(
                    move || r.via_invitation,
                    || ui::pill("Used your code", || Tone::Accent),
                ))
                .child(when(
                    move || r.route != dexdrop_core::api::Route::Nearby,
                    move || ui::pill(ui::route_label(r.route).0, || Tone::Accent),
                ))
                .child(when(
                    move || !enough,
                    || ui::pill("Not enough space", || Tone::Danger),
                )),
        )
        .child(when(move || !browser, {
            let sas = r.sas.clone();
            move || {
                view()
                    .items_center()
                    .gap(px(2.0))
                    .py(px(space::M))
                    .rounded(px(ui::radius::lg()))
                    .bg(move || theme().muted)
                    .child(muted("Same number on both screens?"))
                    .child(
                        text(sas.clone())
                            .text_size(px(ui::size::HEADLINE))
                            .font_weight(FontWeight::BOLD)
                            .letter_spacing(px(3.0))
                            .text_color(move || theme().foreground)
                            .label(format!("Verification number {sas}")),
                    )
            }
        }))
        .child(when(
            move || !trusted,
            move || {
                ui::group().bg(move || theme().background).child(
                    ui::switch_row(
                        ui::glyph(Icon::UserCheck, 28.0),
                        "Trust this device",
                        move || trust.get(),
                        move |on| trust.set(on),
                    )
                    .test_id("trust"),
                )
            },
        ))
        .child(when(
            move || options.get(),
            move || {
                ui::group()
                    .bg(move || theme().background)
                    .child(conflict_picker(conflict))
            },
        ))
        .child(when(
            move || !options.get(),
            move || {
                ui::icon_btn(Icon::Sliders, "Options", Variant::Plain)
                    .self_center()
                    .on_press(move || options.set(true))
            },
        ))
        .child(
            view()
                .flex_row()
                .gap(px(space::M))
                .child(
                    ui::icon_btn(Icon::X, "Decline", Variant::Secondary)
                        .test_id("decline")
                        .flex_1()
                        .on_press(move || respond(false)),
                )
                .child(
                    ui::icon_btn(Icon::Receive, "Accept", Variant::Primary)
                        .test_id("accept")
                        .flex_1()
                        .disabled(move || !enough)
                        .on_press(accept),
                ),
        )
}

/// What a request's list holds, as its heading counts it: its top-level
/// files and folders ("2 files and a folder"), or "60 items" past the
/// fifty listed.
fn request_counted(r: &IncomingRequest) -> String {
    if r.items.is_empty() {
        return counted(r.files, r.folders);
    }
    if r.more > 0 {
        return format!("{} items", r.items.len() as u64 + r.more);
    }
    let folders = r.items.iter().filter(|i| i.folder_files.is_some()).count() as u64;
    counted(r.items.len() as u64 - folders, folders)
}

/// "3 files", "a folder", "2 files and a folder".
fn counted(files: u64, folders: u64) -> String {
    let some = |n: u64, one: &str, many: &str| match n {
        1 => format!("a {one}"),
        n => format!("{n} {many}"),
    };
    match (files, folders) {
        (f, 0) => some(f, "file", "files"),
        (0, d) => some(d, "folder", "folders"),
        (f, d) => format!(
            "{} and {}",
            some(f, "file", "files"),
            some(d, "folder", "folders")
        ),
    }
}

/// What a request brings (its top-level items): one is a card with its
/// picture or kind and its name in full; several are a list, each with its
/// picture or kind, name and size, scrolling past a few rows, and "and 12
/// more" past the fifty listed.
fn offered(r: &IncomingRequest) -> View {
    let items = r.items.clone();
    let more = r.more;
    if let [item] = items.as_slice()
        && more == 0
    {
        let detail = match item.folder_files {
            Some(n) => format!("{} · {}", counted(n, 0), format::bytes(item.bytes)),
            None => format::bytes(item.bytes),
        };
        return view()
            .test_id("request-item")
            .flex_row()
            .items_center()
            .gap(px(space::M))
            .p(px(space::M))
            .rounded(px(ui::radius::lg()))
            .bg(move || theme().muted)
            .child(thumb(item, 56.0))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .child(
                        text(item.name.clone())
                            .test_id("request-name")
                            .text_size(px(ui::size::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .number_of_lines(2)
                            .text_color(move || theme().foreground),
                    )
                    .child(muted(detail).text_size(px(ui::size::CAPTION))),
            );
    }
    let rows = items.iter().map(|item| {
        let size = match item.folder_files {
            Some(n) => format!("{} · {}", counted(n, 0), format::bytes(item.bytes)),
            None => format::bytes(item.bytes),
        };
        view()
            .test_id("request-item")
            .flex_row()
            .items_center()
            .gap(px(space::M))
            .px(px(space::M))
            .min_h(px(48.0))
            .child(thumb(item, 36.0))
            .child(
                text(item.name.clone())
                    .flex_1()
                    // Shrinks to end in "…" before the size, never under it.
                    .min_w(px(0.0))
                    .text_size(px(ui::size::SMALL))
                    .font_weight(FontWeight::MEDIUM)
                    .number_of_lines(1)
                    .text_color(move || theme().foreground),
            )
            .child(
                muted(size)
                    .flex_none()
                    .text_size(px(ui::size::CAPTION))
                    .tabular_nums(),
            )
    });
    let list = view()
        .py(px(space::XS))
        .children(rows.collect::<Vec<_>>())
        .child(when(
            move || more > 0,
            move || {
                muted(format!("and {more} more"))
                    .text_size(px(ui::size::CAPTION))
                    .px(px(space::M))
                    .py(px(space::S))
            },
        ));
    // A few rows show; the rest scroll (the row cut in half says so).
    view()
        .test_id("request-items")
        .rounded(px(ui::radius::lg()))
        .bg(move || theme().muted)
        .overflow_hidden()
        .child(
            scroll()
                .max_h(px(if ui::mobile() { 172.0 } else { 220.0 }))
                .child(list),
        )
}

/// An item's picture (the sender's preview, cropped to a rounded square)
/// or its kind: a folder, or the file's kind by its name.
fn thumb(item: &dexdrop_core::api::RequestItem, side: f32) -> View {
    let frame = view()
        .size(px(side))
        .flex_none()
        .items_center()
        .justify_center()
        .accessible(false);
    match (&item.preview, item.folder_files) {
        (Some(picture), _) => frame
            .test_id("request-preview")
            .rounded(px(ui::radius::md()))
            .overflow_hidden()
            .bg(move || theme().card)
            .child(
                image(picture.clone())
                    .size_full()
                    .object_fit(nsh_core::ResizeMode::Cover),
            ),
        (None, Some(_)) => frame.child(ui::kind_glyph(Icon::Folder, side * 0.78)),
        (None, None) => frame.child(ui::file_badge(&item.name, side * 0.78)),
    }
}

/// What to do with a file that already exists: the system's segmented
/// control on iOS, NSH's toggle group elsewhere ([`ui::segmented`]).
fn conflict_picker(conflict: Signal<ConflictPolicy>) -> impl IntoElement {
    const POLICIES: [(&str, ConflictPolicy); 3] = [
        ("Keep both", ConflictPolicy::KeepBoth),
        ("Skip", ConflictPolicy::Skip),
        ("Replace", ConflictPolicy::Replace),
    ];
    view()
        .px(px(space::L))
        .py(px(space::M))
        .gap(px(space::S))
        .child(muted("If a file is already there"))
        .child(ui::segmented(
            &POLICIES,
            move || conflict.get(),
            move |c| conflict.set(c),
        ))
}

#[cfg(test)]
mod tests {
    use dexdrop_core::{
        api::{Route, TransferSnapshot, TransferState},
        store::Direction,
    };

    use super::{TEXT_TO_COPY, received_text, slow_nearby};

    fn moving(route: Route, rate: f64, eta: u64) -> TransferSnapshot {
        TransferSnapshot {
            id: Default::default(),
            direction: Direction::Outgoing,
            peer_id: None,
            peer_name: String::new(),
            peer_platform: String::new(),
            label: String::new(),
            files: 1,
            folders: 0,
            total_bytes: 1 << 30,
            bytes_done: 1 << 20,
            files_done: 0,
            files_failed: 0,
            files_skipped: 0,
            rate: Some(rate),
            eta: Some(eta),
            state: TransferState::Transferring,
            sas: None,
            saved_to: None,
            failures: Vec::new(),
            current: None,
            started: 0,
            average_rate: None,
            saved_files: Vec::new(),
            route: Some(route),
            peer_avatar: None,
            items: Vec::new(),
            group: None,
            browser_invitation: None,
        }
    }

    /// The slow-Wi-Fi hint: on this network, under 5 MB/s once the rate is
    /// steady, with at least 10 s left; not over the internet (its speed is
    /// the uplink's), not for what is about to finish.
    #[test]
    fn slow_wifi_is_said_only_when_it_is_the_network() {
        assert!(slow_nearby(&moving(Route::Nearby, 2_000_000.0, 60)));
        assert!(!slow_nearby(&moving(Route::Nearby, 40_000_000.0, 60)));
        assert!(!slow_nearby(&moving(Route::Nearby, 2_000_000.0, 5)));
        assert!(!slow_nearby(&moving(Route::Relayed, 2_000_000.0, 60)));
        let mut paused = moving(Route::Nearby, 2_000_000.0, 60);
        paused.state = TransferState::Paused { by_peer: false };
        assert!(!slow_nearby(&paused));
    }

    /// A finished incoming transfer that brought one small text file
    /// offers it to copy; a large one, several files, a sent one or an
    /// unfinished one do not.
    #[test]
    fn one_small_text_file_received_is_offered_to_copy() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("Meeting at 5.txt");
        std::fs::write(&note, "Meeting at 5").unwrap();
        let mut t = moving(Route::Nearby, 1.0, 1);
        t.direction = Direction::Incoming;
        t.state = TransferState::Completed;
        t.saved_files = vec![note.clone()];
        assert_eq!(received_text(&t), Some(note.clone()));

        let mut sent = t.clone();
        sent.direction = Direction::Outgoing;
        assert_eq!(received_text(&sent), None);
        let mut moving_still = t.clone();
        moving_still.state = TransferState::Transferring;
        assert_eq!(received_text(&moving_still), None);
        let mut two = t.clone();
        two.saved_files.push(note.clone());
        assert_eq!(received_text(&two), None);

        let photo = dir.path().join("photo.jpg");
        std::fs::write(&photo, [0u8; 4]).unwrap();
        let mut not_text = t.clone();
        not_text.saved_files = vec![photo];
        assert_eq!(received_text(&not_text), None);

        let big = dir.path().join("log.txt");
        std::fs::write(&big, vec![b'a'; TEXT_TO_COPY as usize + 1]).unwrap();
        let mut large = t;
        large.saved_files = vec![big];
        assert_eq!(received_text(&large), None);
    }
}
