//! History: transfers running now, then what was sent and received.

use dexdrop_core::{
    api::{Command, TransferSnapshot},
    store::{Direction, HistoryEntry, Outcome},
};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::state::desktop_platform;
use crate::state::engine;

use crate::{
    bridge,
    pages::{body, home, transfer},
    state::{Route, push},
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// Which transfers to list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Sent,
    Received,
}

impl Filter {
    const ALL_BY_LABEL: [(ui::Icon, &'static str, Filter); 3] = [
        (ui::Icon::Clock, "All", Filter::All),
        (ui::Icon::Send, "Sent", Filter::Sent),
        (ui::Icon::Receive, "Received", Filter::Received),
    ];

    fn keeps(self, direction: Direction) -> bool {
        match self {
            Filter::All => true,
            Filter::Sent => direction == Direction::Outgoing,
            Filter::Received => direction == Direction::Incoming,
        }
    }
}

pub fn page() -> impl IntoElement {
    let filter = signal(Filter::All);
    let active = move || {
        engine::transfers().with(|engine::Transfers(transfers)| {
            transfers
                .iter()
                .filter(|t| filter.get().keeps(t.direction))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let active = computed(active);
    // Which transfers run now: a memo, so the history below is filtered
    // again when one starts or ends, not on every progress update.
    let live = computed(move || {
        engine::transfers().with(|engine::Transfers(transfers)| {
            transfers
                .iter()
                .map(|t| dexdrop_core::hex(&t.id))
                .collect::<Vec<_>>()
        })
    });
    let past = move || {
        let live = live.get();
        crate::state::history().with(|h| {
            h.0.iter()
                .filter(|h| filter.get().keeps(h.direction) && !live.contains(&h.transfer_id))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let past = computed(past);
    let nothing = move || active.with(Vec::is_empty) && past.with(Vec::is_empty);
    body(
        view()
            .gap(px(space::XL))
            .child(filter_bar(filter))
            .child(when(
                move || !active.with(Vec::is_empty),
                move || {
                    view()
                        .gap(px(space::M))
                        .child(ui::section("This session"))
                        .child(
                            ui::bleed(ui::group()).child(
                                // Virtualized (NSH lists): only the rows near the
                                // screen exist, in the page's scroll view.
                                virtual_list(
                                    move || active.with(Vec::len),
                                    move |at| {
                                        session_row(move || {
                                            active.with(|a| a.get(at.index()).cloned())
                                        })
                                    },
                                )
                                .keys(move || {
                                    active.with(|a| a.iter().map(|t| t.id).collect::<Vec<_>>())
                                })
                                .separator(|| ui::separator(68.0))
                                .estimated_item_size(px(68.0))
                                .viewport(ListViewport::Parent),
                            ),
                        )
                },
            ))
            .child(when(
                move || !past.with(Vec::is_empty),
                move || {
                    view()
                        .gap(px(space::M))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(ui::section("Earlier").flex_1())
                                // iOS has it in the navigation bar's More.
                                .children((os() != nsh_core::platform::Os::Ios).then(|| {
                                    ui::icon_btn(Icon::Trash, "Clear", Variant::Plain)
                                        .test_id("clear-history")
                                        .on_press(ask_clear)
                                })),
                        )
                        .child(
                            ui::bleed(ui::group()).test_id("history-list").child(
                                virtual_list(
                                    move || past.with(Vec::len),
                                    move |at| {
                                        row(move || past.with(|p| p.get(at.index()).cloned()))
                                    },
                                )
                                .keys(move || {
                                    past.with(|p| {
                                        p.iter().map(|h| h.transfer_id.clone()).collect::<Vec<_>>()
                                    })
                                })
                                .separator(|| ui::separator(68.0))
                                .estimated_item_size(px(68.0))
                                .viewport(ListViewport::Parent),
                            ),
                        )
                },
            ))
            .child(when(nothing, || {
                ui::empty(ui::Art::History, "Files you send and receive show up here.")
            })),
    )
}

/// All / Sent / Received, each with its icon: the system's segmented
/// control on iOS (titles), NSH's toggle group elsewhere
/// ([`ui::segmented_icons`]).
fn filter_bar(filter: Signal<Filter>) -> impl IntoElement {
    ui::segmented_icons(
        &Filter::ALL_BY_LABEL,
        move || filter.get(),
        move |f| filter.set(f),
    )
}

/// A transfer of this session: its progress, a tap from its details.
fn session_row(t: impl Fn() -> Option<TransferSnapshot> + Copy + 'static) -> impl IntoElement {
    // A recycled cell shows another row: everything reads the row anew,
    // through one memo of it without its lists (copied once an update, not
    // in each binding).
    let snapshot = computed(move || t().map(|t| t.without_lists()).unwrap_or_default());
    let s = move || snapshot.get();
    // Only finishing swaps the ring for the outcome's mark: a progress
    // update redraws the ring, it does not build it again.
    let ended = computed(move || {
        snapshot.with(|s| s.state.is_finished().then(|| transfer::mark(&s.state)))
    });
    let line = move || {
        let s = s();
        let dir = if s.direction == Direction::Outgoing {
            "To"
        } else {
            "From"
        };
        format!("{dir} {} · {}", s.peer_name, transfer::one_line(&s))
    };
    ui::pressable()
        // What a screen reader says is what the row shows: the label, who
        // and how far (not the title alone).
        .accessibility_label(move || Some(SharedString::from(format!("{}, {}", s().label, line()))))
        .on_press(move || {
            if let Some(t) = t() {
                push(Route::Transfer(Some(t.id)));
            }
        })
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::L))
        .py(px(space::M))
        .hover(move |st| st.bg(move || theme().muted.opacity(0.5)))
        .active(move |st| st.bg(move || theme().muted))
        .child(dynamic(move || {
            if let Some((mark, tone)) = ended.get() {
                ui::soft_glyph(mark, tone, 40.0).into_element()
            } else {
                ui::progress_ring(
                    move || s().progress(),
                    move || transfer::tone_of(&s().state),
                    40.0,
                )
                .into_element()
            }
        }))
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(ui::strong(move || s().label).number_of_lines(1))
                .child(muted(line).number_of_lines(1)),
        )
        .child(ui::icon(Icon::ChevronRight, 18.0, move || {
            theme().muted_foreground
        }))
}

/// iOS: History's actions in the navigation bar, UIKit's own (ADR-023):
/// More with Clear History, while there is something to clear (the
/// page's own Clear button is for the other platforms).
pub fn header_items() -> Vec<nsh_core::element::header::HeaderItem> {
    use nsh_core::element::{desktop::MenuItem, header::HeaderItem};
    if crate::state::history().with(|h| h.0.is_empty()) {
        return Vec::new();
    }
    vec![
        HeaderItem::symbol("ellipsis.circle")
            .label("More")
            .key("history-more")
            .menu([MenuItem::new("Clear History")
                .destructive(true)
                .on_select(ask_clear)]),
    ]
}

/// Asks, then clears the history (the files stay).
fn ask_clear() {
    ui::confirm(
        "Clear History?",
        "Every past transfer leaves the list. The files stay where they are.",
        "Clear",
        || {
            bridge::send(Command::ClearHistory);
            bridge::send(Command::ClearFinished);
        },
    )
}

/// iOS: a past transfer's actions in the navigation bar: More with Remove
/// from History.
pub fn past_header_items(id: String) -> Vec<nsh_core::element::header::HeaderItem> {
    use nsh_core::element::{desktop::MenuItem, header::HeaderItem};
    let entry = crate::state::history().with(|h| h.0.iter().find(|e| e.transfer_id == id).cloned());
    if entry.is_none() {
        return Vec::new();
    }
    vec![
        HeaderItem::symbol("ellipsis.circle")
            .label("More")
            .key("past-more")
            .menu([MenuItem::new("Remove from History")
                .destructive(true)
                .on_select(move || ask_remove(entry.clone()))]),
    ]
}

/// A past transfer: a tap shows its details. Reads `entry` in every
/// binding, so a recycled list cell shows its new row.
/// Asks, then removes a past transfer from the history (its files stay).
fn ask_remove(entry: Option<HistoryEntry>) {
    let Some(e) = entry else { return };
    crate::device::buzz(crate::device::Buzz::Tap);
    let id = e.transfer_id.clone();
    ui::confirm(
        format!("Remove {} from History?", e.label),
        "The files stay where they are.",
        "Remove",
        move || crate::bridge::send(dexdrop_core::api::Command::RemoveHistory(id)),
    );
}

pub fn row(entry: impl Fn() -> Option<HistoryEntry> + Copy + 'static) -> impl IntoElement {
    // One memo per cell: its bindings read it rather than each copying the
    // entry (with up to a hundred files) for themselves.
    let shown = computed(entry);
    let entry = move || shown.get();
    let field = move |f: fn(&HistoryEntry) -> String| {
        move || shown.with(|e| e.as_ref().map(f).unwrap_or_default())
    };
    let outcome = computed(move || {
        shown.with(|e| {
            e.as_ref().map(|e| match e.outcome {
                Outcome::Completed => (Icon::Check, Tone::Success, "done"),
                Outcome::Partial { .. } => (Icon::Alert, Tone::Warning, "partly done"),
                Outcome::Declined => (Icon::X, Tone::Neutral, "declined"),
                Outcome::Cancelled => (Icon::X, Tone::Neutral, "stopped"),
                Outcome::Failed(_) => (Icon::Alert, Tone::Danger, "failed"),
            })
        })
    });
    // Its context menu (a right click, a held finger, Shift+F10 or the
    // Menu key) offers Remove.
    let remove = ui::Action::new("Remove from History", move || ask_remove(entry())).destructive();
    // Shown beside the list (a wide window's split view, ADR-023).
    let shown_beside = move || {
        crate::state::history_split()
            && shown.with(|e| {
                e.as_ref().is_some_and(|e| {
                    crate::state::past_shown()
                        .with(|s| s.0.as_deref() == Some(e.transfer_id.as_str()))
                })
            })
    };
    let row = view()
        .role(nsh_core::element::AccessibilityRole::Button)
        .focusable(true)
        .focus_visible(ui::ring)
        // The row's words and how it ended, which its mark shows only as an
        // icon and a color.
        .optional_label(move || {
            shown.with(|e| {
                e.as_ref().map(|e| {
                    let how = outcome.with(|o| o.map(|(_, _, how)| how).unwrap_or_default());
                    SharedString::from(format!(
                        "{}, {}, {how}, {}",
                        e.label,
                        home::summary(e),
                        ago(e.finished)
                    ))
                })
            })
        })
        .on_press(move || {
            if let Some(e) = entry() {
                // A wide window shows it beside the list (ADR-023).
                if crate::state::history_split() {
                    crate::state::past_shown().set(crate::state::PastShown(Some(e.transfer_id)));
                } else {
                    push(Route::Past(e.transfer_id));
                }
            }
        })
        // The one shown beside the list.
        .accessibility_state(move || nsh_core::element::AccessibilityState {
            selected: shown_beside(),
            ..Default::default()
        })
        .style_when(shown_beside, |s| {
            s.bg(move || theme().primary.opacity(0.12))
        })
        .hover(move |s| s.bg(move || theme().muted.opacity(0.5)))
        .active(move |s| s.bg(move || theme().muted))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .px(px(space::L))
                .py(px(space::M))
                .child(dynamic(move || entry().map(row_picture)))
                .child(
                    view()
                        .flex_1()
                        // Its lines end in "…" in a narrow column (the
                        // split view's list) rather than run under the
                        // marks after them.
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(ui::body(field(|e| e.label.clone())).number_of_lines(1))
                        .child(
                            muted(field(|e| {
                                format!("{} · {}", home::summary(e), ago(e.finished))
                            }))
                            .number_of_lines(1),
                        ),
                )
                .child(dynamic(move || {
                    outcome
                        .get()
                        .map(|(mark, tone, _)| ui::icon(mark, 18.0, move || ui::tone_color(tone)))
                }))
                .child(ui::icon(Icon::ChevronRight, 16.0, move || {
                    theme().muted_foreground
                })),
        );
    ui::context_menu(row, vec![remove])
}

/// A past transfer's picture: its first photo when still on this device,
/// else its kind (which way it went is in its text: "To", "From").
fn row_picture(e: HistoryEntry) -> View {
    let preview = e
        .items
        .iter()
        .find_map(|i| crate::files::preview_of(i).map(|p| (i.name().to_owned(), p)));
    view().child(match &preview {
        Some((name, p)) => crate::files::thumb(name, Some(p), 40.0, ui::radius::md()),
        None => ui::file_badge(&e.label, 40.0),
    })
}

// ---------------------------------------------------------------- details

fn outcome_of(o: &Outcome) -> (&'static str, Tone) {
    match o {
        Outcome::Completed => ("Completed", Tone::Success),
        Outcome::Partial { .. } => ("Completed with issues", Tone::Warning),
        Outcome::Declined => ("Declined", Tone::Neutral),
        Outcome::Cancelled => ("Cancelled", Tone::Neutral),
        Outcome::Failed(_) => ("Failed", Tone::Danger),
    }
}

/// A past transfer in full: what, with whom, when, how fast, which way,
/// and its files.
pub fn past_page(id: String) -> impl IntoElement {
    let entry = crate::state::history()
        .with_untracked(|h| h.0.iter().find(|h| h.transfer_id == id).cloned());
    body(match entry {
        None => ui::empty(
            ui::Art::History,
            "This transfer is no longer in the history.",
        )
        .into_element(),
        Some(e) => details(e).into_element(),
    })
}

fn details(e: HistoryEntry) -> impl IntoElement {
    let outgoing = e.direction == Direction::Outgoing;
    let (status, tone) = outcome_of(&e.outcome);
    let photos = crate::files::photo_strip(&e.items, 6);
    let video = e
        .items
        .iter()
        .filter(|i| crate::files::is_video(i.name()))
        .find_map(|i| i.local.clone().filter(|p| p.exists()));
    let size_line = {
        let mut parts = vec![dexdrop_core::format::bytes(e.bytes)];
        parts.push(if e.files == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", e.files)
        });
        parts.join(" · ")
    };
    let hero = ui::tile()
        .items_center()
        .gap(px(space::M))
        .py(px(space::XL))
        .child(match photos {
            Some(strip) => strip.into_element(),
            None => view().child(ui::file_badge(&e.label, 88.0)).into_element(),
        })
        .child(
            ui::title(e.label.clone())
                .text_center()
                .w_full()
                .number_of_lines(2),
        )
        .child(ui::pill(status, move || tone).self_center())
        .child(muted(size_line))
        .children(video.map(|path| {
            ui::icon_btn(Icon::Play, "Play video", Variant::Primary)
                .on_press(move || crate::files::open(path.clone()))
        }));

    let (name, platform, avatar) = (
        e.peer_name.clone(),
        e.peer_platform.clone(),
        e.peer_avatar.clone(),
    );
    let peer = ui::tile()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .child({
            let who = signal((name.clone(), platform.clone(), avatar.clone()));
            ui::avatar(
                move || who.with(|w| w.0.clone()),
                move || who.with(|w| w.1.clone()),
                move || who.with(|w| w.2.clone()),
                48.0,
            )
        })
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(
                    muted(if outgoing { "Sent to" } else { "Received from" })
                        .text_size(px(ui::size::CAPTION)),
                )
                .child(ui::strong(name.clone()).number_of_lines(1))
                .child(
                    muted(crate::state::platform_label(&platform).to_owned())
                        .text_size(px(ui::size::CAPTION)),
                ),
        );

    let mut facts: Vec<(Icon, &'static str, String)> = vec![(
        Icon::Clock,
        if outgoing { "Sent" } else { "Received" },
        when_text(e.finished),
    )];
    if let Some(started) = e.started.filter(|s| *s <= e.finished) {
        facts.push((
            Icon::Refresh,
            "Took",
            dexdrop_core::format::duration((e.finished - started).max(1)),
        ));
    }
    if let Some(rate) = e.average_rate {
        facts.push((
            Icon::Send,
            "Average speed",
            dexdrop_core::format::rate(rate),
        ));
    }
    if let Some(route) = e.route {
        let (label, icon) = ui::route_label(route);
        facts.push((icon, "Connection", label.to_owned()));
    }
    match &e.outcome {
        Outcome::Partial { failed, skipped } => {
            let mut parts = Vec::new();
            if *failed > 0 {
                parts.push(format!("{failed} failed"));
            }
            if *skipped > 0 {
                parts.push(format!("{skipped} skipped"));
            }
            facts.push((Icon::Alert, "Issues", parts.join(", ")));
        }
        Outcome::Failed(reason) => {
            facts.push((
                Icon::Alert,
                "Reason",
                crate::errors::plain(reason, "The transfer stopped."),
            ));
        }
        _ => {}
    }
    facts.push((Icon::Shield, "Encryption", "End to end".to_owned()));
    let info = ui::group().children(facts.into_iter().enumerate().map(
        |(i, (icon, label, value))| {
            view()
                .child(when(move || i > 0, || ui::separator(58.0)))
                .child(fact(icon, label, value))
        },
    ));

    let saved_to = e.saved_to.clone().filter(|_| !outgoing);
    let folder = saved_to.clone().map(|dir| {
        let label = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.to_string_lossy().into_owned());
        // Computers show it in its folder; phones have nothing to open it
        // in, so there it is a fact, not a control.
        if !desktop_platform() {
            return ui::group().child(fact(Icon::Folder, "Saved in", label));
        }
        ui::group().child(ui::nav_row(
            ui::glyph(Icon::Folder, 30.0),
            "Saved in",
            label,
            move || {
                let shown = reveal_path(dir.clone());
                spawn(async move {
                    let _ = shown.await;
                });
            },
        ))
    });

    let items = e.items.clone();
    let files = (!items.is_empty()).then(|| {
        view()
            .gap(px(space::S))
            .child(ui::section(if e.files == 1 { "File" } else { "Files" }))
            .child(crate::files::list(items, e.files))
    });

    view()
        .gap(px(space::XL))
        .child(hero)
        .child(peer)
        .child(
            view()
                .gap(px(space::S))
                .child(ui::section("Details"))
                .child(info),
        )
        .children(folder)
        .children(files)
}

/// A fact about a transfer: its glyph, what it is, and its value.
fn fact(icon: Icon, label: &'static str, value: String) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(ui::hit() + 8.0))
        .px(px(space::L))
        .py(px(space::S))
        .child(ui::glyph(icon, 30.0))
        .child(ui::body(label).flex_1())
        .child(
            muted(value)
                .number_of_lines(2)
                .max_w(px(220.0))
                .text_right(),
        )
}

/// "Today, 14:05", "Yesterday, 09:12", "Mon 3 Nov 2026, 18:40" in local time,
/// on the 12- or 24-hour clock the user chose ("Today, 2:05 PM").
pub fn when_text(unix: u64) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = Local.timestamp_opt(unix as i64, 0).single() else {
        return String::new();
    };
    // Today by the app's clock (the system's, or a test's manual one), as
    // `ago` reads it (the skill: `nsh_core::time` in place of the system's).
    let now = (nsh_core::time::unix_ms() / 1000.0) as i64;
    let Some(today) = Local.timestamp_opt(now, 0).single().map(|n| n.date_naive()) else {
        return String::new();
    };
    let day = t.date_naive();
    // The user's clock: 14:05 or 2:05 PM (NSH's locale settings).
    let twelve = nsh_core::element::locale_settings()
        .hour_cycle
        .twelve_hour();
    let time = t.format(if twelve { "%-I:%M %p" } else { "%H:%M" });
    if day == today {
        format!("Today, {time}")
    } else if today.pred_opt() == Some(day) {
        format!("Yesterday, {time}")
    } else {
        format!("{}, {time}", t.format("%a %-d %b %Y"))
    }
}

/// "Just now", "5 min ago", "Yesterday", "3 days ago".
pub fn ago(when: u64) -> String {
    // The app's clock (the system's, or a test's manual one).
    let now = (nsh_core::time::unix_ms() / 1000.0) as u64;
    let s = now.saturating_sub(when);
    match s {
        0..60 => "Just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        86_400..172_800 => "Yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn times_read_naturally() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(ago(now), "Just now");
        assert_eq!(ago(now - 300), "5 min ago");
        assert_eq!(ago(now - 90_000), "Yesterday");
        assert_eq!(ago(now - 3 * 86_400), "3 days ago");
    }
}
