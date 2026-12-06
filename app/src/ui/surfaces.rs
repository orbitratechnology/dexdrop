//! Cards, groups, rows, status marks and empty states.

use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

use super::*;

// ---------------------------------------------------------------- surfaces

/// The fill of cards and groups: white in light, on the off-white page
/// with a soft shadow (`edged`); one step above the page's background in
/// dark.
pub fn surface() -> AdaptiveColor {
    theme().card
}

/// A rounded group of rows on the page's grouped background.
pub fn group() -> View {
    edged(
        view()
            .rounded(px(radius::lg()))
            .bg(surface)
            .overflow_hidden(),
    )
}

/// The page's side margin on phones ([`crate::pages::body`]), which lists
/// run past to reach the screen's edges.
pub const PHONE_GUTTER: f32 = space::L;

/// A list's group, edge to edge on phones: the rows run the full width of
/// the screen, past the page's margins, as a flat band (no corners, no
/// shadow), so every row is pressable from edge to edge and within a
/// thumb's reach. The rows keep their own 16 pt inset, lined up with the
/// page's headings. On computers and tablets' wide windows the group stays
/// the rounded card it was.
pub fn bleed(v: View) -> View {
    if mobile() {
        v.mx(px(-PHONE_GUTTER)).rounded(px(0.0)).shadow_none()
    } else {
        v
    }
}

/// A row that scrolls sideways (chips, devices): on phones it reaches the
/// screen's edges, its first item lined up with the page's margin and the
/// last one able to scroll to the edge.
pub fn side_scroll(row: View) -> impl IntoElement {
    let phone = mobile();
    scroll()
        .horizontal()
        .style_when(move || phone, |s| s.mx(px(-PHONE_GUTTER)))
        .child(row.style_when(move || phone, |s| s.px(px(PHONE_GUTTER))))
}

/// A soft shadow under a card: in light, cards and the page are both
/// white; no borders anywhere. In dark, where a shadow barely shows, its
/// hairline edge ([`Edge`]) lifts it instead.
pub fn edged(v: View) -> View {
    v.shadow_md().edge()
}

/// The hairline of a raised surface (a card, sheet, dialog, menu or toast):
/// in dark a 1 pt light line inside its edge (`edge`, white at 6%), as a
/// lighter fill alone barely parts near-black surfaces; nothing in light,
/// where the shadow does it. Drawn inside, it takes no space and nothing
/// that clips cuts it.
pub trait Edge: Styled {
    fn edge(self) -> Self {
        self.inset_ring(px(1.0))
            .inset_ring_color(move || token("edge", theme().border.opacity(0.0)))
    }
}

impl<T: Styled> Edge for T {}

/// A tile: a rounded card.
pub fn tile() -> View {
    view()
        .p(px(space::L))
        .gap(px(space::M))
        .rounded(px(radius::xl()))
        .bg(surface)
        .shadow_md()
        .edge()
}

/// A row of a [`group`]: leading view, a title with a detail line under it
/// (left out when empty), and a trailing view.
pub fn row(
    leading: impl IntoElement,
    title: impl IntoReactive<SharedString> + 'static,
    detail: impl Fn() -> String + Copy + 'static,
    trailing: impl IntoElement,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(hit() + 12.0))
        .px(px(space::L))
        .py(px(space::S))
        .child(leading)
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(body(title).number_of_lines(1))
                .child(when(
                    move || !detail().is_empty(),
                    move || muted(detail).number_of_lines(1),
                )),
        )
        .child(trailing)
}

/// A pressable row with a chevron.
pub fn nav_row(
    leading: impl IntoElement,
    title: impl IntoReactive<SharedString> + 'static,
    value: impl IntoReactive<SharedString> + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    pressable()
        .on_press(on_press)
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(hit() + 12.0))
        .px(px(space::L))
        .py(px(space::S))
        .active(move |s| s.bg(move || theme().muted))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.6)))
        .child(leading)
        .child(body(title).flex_1().number_of_lines(1))
        .child(muted(value).number_of_lines(1).max_w(px(180.0)))
        .child(icon(Icon::ChevronRight, 18.0, move || {
            theme().muted_foreground
        }))
}

/// A thin separator inside a [`group`], inset past the leading glyph.
pub fn separator(inset: f32) -> View {
    view()
        .h(px(1.0))
        .ml(px(inset))
        .bg(move || theme().border.opacity(0.6))
}

/// A rounded group of rows with no shadow: the grouped style of iOS's
/// lists, white cells on the page's grouped background (one step above it
/// in dark).
pub fn flat_group() -> View {
    view()
        .rounded(px(radius::lg()))
        .bg(surface)
        .edge()
        .overflow_hidden()
}

/// A pass: one centered card holding what the other device scans (Receive's
/// code and QR, a shown invitation), with `top` (this device's avatar)
/// sitting on its top edge in a ring of the card's color. `top_side` is
/// `top`'s diameter. The card is as wide as the page allows, up to 380 pt.
pub fn pass(top: impl IntoElement, top_side: f32, content: impl IntoElement) -> View {
    let ring = 4.0;
    let half = top_side / 2.0 + ring;
    view()
        .self_stretch()
        .items_center()
        .pt(px(half))
        .child(
            edged(
                view()
                    .w_full()
                    .max_w(px(380.0))
                    .items_center()
                    .pt(px(half + space::S))
                    .pb(px(space::XL))
                    .px(px(space::XL))
                    .gap(px(space::M))
                    .rounded(px(radius::xxl()))
                    .bg(surface),
            )
            .child(content),
        )
        .child(
            view()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .items_center()
                .child(
                    view()
                        .p(px(ring))
                        .rounded(px(radius::FULL))
                        .bg(surface)
                        .child(top),
                ),
        )
}

/// A row of a [`group`] for a choice with something to say about it: a
/// glyph, a title, a line under it (any element: a warning in red, two
/// lines), and a small action at its end ([`small_btn`]).
pub fn option_row(
    leading: impl IntoElement,
    title: impl IntoReactive<SharedString> + 'static,
    detail: impl IntoElement,
    trailing: impl IntoElement,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(hit() + 16.0))
        .px(px(space::L))
        .py(px(space::M))
        .child(leading)
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(
                    body(title)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1),
                )
                .child(detail),
        )
        .child(trailing)
}

/// A pressable row that does something at once (a sheet's choices): a
/// tinted glyph and its words, the whole row the press target.
pub fn action_row(i: Icon, label: &'static str) -> ButtonElement {
    pressable()
        .accessibility_label(label)
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(hit() + 12.0))
        .px(px(space::L))
        .py(px(space::S))
        .active(move |s| s.bg(move || theme().muted))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.6)))
        .child(soft_glyph(i, Tone::Accent, 36.0))
        .child(body(label).flex_1().number_of_lines(1))
}

/// A figure's value, as it is now.
pub type Figure = Box<dyn Fn() -> String>;

/// A row of a few figures on a card, each its value over its name (Devices
/// 1 of 3 · Size 12 MB · Speed 4 MB/s), split by thin rules: one reading
/// to screen readers per figure.
pub fn stats(figures: Vec<(&'static str, Figure)>) -> View {
    let n = figures.len();
    flat_group()
        .flex_row()
        .self_stretch()
        .py(px(space::M))
        .children(
            figures
                .into_iter()
                .enumerate()
                .map(move |(i, (name, value))| {
                    let value: std::rc::Rc<dyn Fn() -> String> = value.into();
                    let read = value.clone();
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap(px(2.0))
                        .border_r(px(if i + 1 < n { 1.0 } else { 0.0 }))
                        .border_color(move || theme().border.opacity(0.6))
                        .accessible(true)
                        .label(move || format!("{name}: {}", read()))
                        .child(
                            text(move || value())
                                .number_of_lines(1)
                                .text_size(px(size::HEADING))
                                .font_weight(FontWeight::SEMIBOLD)
                                .tabular_nums()
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            text(name)
                                .number_of_lines(1)
                                .text_size(px(size::CAPTION))
                                .text_color(move || theme().muted_foreground),
                        )
                }),
        )
}

/// A short status label on a tinted capsule.
pub fn pill(
    label: impl IntoReactive<SharedString> + 'static,
    tone: impl Fn() -> Tone + Copy + 'static,
) -> View {
    view()
        .flex_row()
        .self_start()
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(radius::FULL))
        .bg(move || tone_color(tone()).opacity(0.14))
        .child(
            text(label)
                .text_size(px(size::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || tone_color(tone())),
        )
}

/// A small status dot.
pub fn dot(tone: impl Fn() -> Tone + 'static) -> View {
    view()
        .size(px(8.0))
        .rounded(px(radius::xs()))
        .bg(move || tone_color(tone()))
}

/// The app's illustrations: clean vector pictures in the icon's blues for
/// empty states, waits and outcomes (`app/assets/art`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Art {
    History,
    Devices,
    Done,
    Failed,
    Waiting,
    Trusted,
    Apps,
    Drop,
}

impl Art {
    fn asset(self) -> nsh_core::element::ImageAsset {
        match self {
            Art::History => asset!("art/history.svg"),
            Art::Devices => asset!("art/devices.svg"),
            Art::Done => asset!("art/done.svg"),
            Art::Failed => asset!("art/failed.svg"),
            Art::Waiting => asset!("art/waiting.svg"),
            Art::Trusted => asset!("art/trusted.svg"),
            Art::Apps => asset!("art/apps.svg"),
            Art::Drop => asset!("art/drop.svg"),
        }
    }
}

/// An illustration `width` wide (4:3), decorative: the words beside it
/// say what it means.
pub fn art(a: Art, width: f32) -> nsh_core::element::Image {
    image(a.asset())
        .test_id(&format!("art-{}", format!("{a:?}").to_ascii_lowercase()))
        .w(px(width))
        .h(px(width * 0.75))
        .accessible(false)
}

/// An illustration and one line for an empty state.
pub fn empty(a: Art, line: impl IntoReactive<SharedString> + 'static) -> View {
    view()
        .items_center()
        .gap(px(space::M))
        .py(px(space::XL))
        .child(art(a, 200.0))
        .child(
            muted(line)
                .text_center()
                .w_full()
                .max_w(px(280.0))
                .self_center(),
        )
}
