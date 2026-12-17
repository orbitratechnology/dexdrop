//! Progress, waiting and the QR code, drawn.

use nsh_base::theme;
use nsh_core::{element::AccessibilityRole, prelude::*};

use super::*;

/// A theme color as the current appearance shows it (for drawing).
fn pick(color: AdaptiveColor) -> Hsla {
    if dark() { color.dark } else { color.light }
}

/// A thin bar that empties as a countdown runs: `left` is the share of
/// the time left (1 full, 0 empty), an animated value the caller runs on
/// the UI thread (keyframes to 0, linear), so the bar moves every frame with
/// no commit (NSH's performance guide: animate natively, never a signal
/// written every frame). The fill is the track's width, slid left by the
/// share gone, so its rounded end stays round. Screen readers hear a
/// progress bar named `label` with `seconds()` left, which changes once a
/// second.
pub fn countdown_bar(
    left: AnimatedValue,
    seconds: impl Fn() -> u32 + 'static,
    label: &'static str,
) -> View {
    // The track's width, for the fill's offset: set as it is laid out.
    let width = animated_value(0.0);
    view()
        .accessible(true)
        .role(AccessibilityRole::Progressbar)
        .label(label)
        .accessibility_value(move || {
            let s = seconds();
            Some(nsh_core::AccessibilityValue {
                min: None,
                max: None,
                now: None,
                text: Some(
                    match s {
                        1 => "1 second left".to_owned(),
                        s => format!("{s} seconds left"),
                    }
                    .into(),
                ),
                ..Default::default()
            })
        })
        .h(px(4.0))
        .w_full()
        .rounded(px(radius::FULL))
        .bg(move || theme().muted)
        .overflow_hidden()
        .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
        .child(
            view()
                .size_full()
                .rounded(px(radius::FULL))
                .bg(move || theme().primary)
                .bind_translate_x(&left.sub(1.0).mul(&width)),
        )
}

/// A circular progress ring of `side` points, the fraction in `value`.
pub fn progress_ring(
    value: impl Fn() -> f64 + Copy + 'static,
    tone: impl Fn() -> Tone + Copy + 'static,
    side: f32,
) -> View {
    let stroke = (side * 0.075).max(6.0);
    let r = (side - stroke) / 2.0;
    view()
        .size(px(side))
        .role(AccessibilityRole::Progressbar)
        .label(move || format!("{}%", (value() * 100.0).round()))
        .child(
            canvas(move || {
                let fraction = value().clamp(0.0, 1.0) as f32;
                let start = -std::f32::consts::FRAC_PI_2;
                let mut painter = Painter::new()
                    .stroke_color(pick(theme().muted))
                    .line_width(stroke)
                    .begin_path()
                    .arc(side / 2.0, side / 2.0, r, 0.0, std::f32::consts::TAU)
                    .stroke();
                if fraction > 0.0 {
                    painter = painter
                        .stroke_color(pick(tone_color(tone())))
                        .line_cap(nsh_core::canvas::LineCap::Round)
                        .begin_path()
                        .arc(
                            side / 2.0,
                            side / 2.0,
                            r,
                            start,
                            start + fraction * std::f32::consts::TAU,
                        )
                        .stroke();
                }
                painter
            })
            .size_full(),
        )
}

/// Rings that pulse out from the center, as a radar looking for devices.
pub fn radar(side: f32, center: impl IntoElement) -> View {
    let ring = move |delay: f32| {
        view()
            .absolute()
            .size(px(side / 2.0))
            .rounded(px(side / 4.0))
            .border_2()
            .border_color(move || theme().foreground.opacity(0.18))
            .animation(
                KeyframeAnimation::new(Keyframes::Ping)
                    .duration(motion::PING)
                    .delay(delay)
                    .frame_rate(motion::LOOP_FPS),
            )
    };
    view()
        .size(px(side))
        .test_id("radar")
        .items_center()
        .justify_center()
        // The pings say "looking"; with reduced motion the still circles do.
        .child(
            when(
                move || !reduce_motion(),
                move || {
                    view()
                        .absolute()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child(ring(0.0))
                        .child(ring(motion::PING / 3.0))
                        .child(ring(motion::PING * 2.0 / 3.0))
                },
            )
            .otherwise(move || {
                // Still: three circles, fainter outwards, where the pings go.
                let still = move |fraction: f32, alpha: f32| {
                    view()
                        .absolute()
                        .size(px(side * fraction))
                        .rounded(px(side * fraction / 2.0))
                        .border_2()
                        .border_color(move || theme().foreground.opacity(alpha))
                };
                view()
                    .absolute()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(still(1.0, 0.06))
                    .child(still(0.76, 0.1))
                    .child(still(0.52, 0.16))
            }),
        )
        .child(center)
}

/// The play mark over a video's picture (a tile, a thumbnail): a dark
/// round chip, `side` across, with the play glyph, legible over any frame.
pub fn play_mark(side: f32) -> View {
    view()
        .size(px(side))
        .rounded(px(radius::FULL))
        .items_center()
        .justify_center()
        .bg(media_chip)
        .accessible(false)
        // The glyph's weight sits left of its box: nudged to look centered.
        .child(icon(Icon::Play, side * 0.46, on_media).ml(px(side * 0.06)))
}

/// A small turning indicator: work in progress without a known end. A
/// faint ring with a bright arc going round it (pulsing instead with
/// reduced motion).
pub fn spinner(side: f32) -> View {
    let animation = if reduce_motion() {
        KeyframeAnimation::new(Keyframes::Pulse)
            .duration(motion::PULSE)
            .frame_rate(motion::LOOP_FPS)
    } else {
        KeyframeAnimation::new(Keyframes::Spin)
            .duration(motion::SPIN)
            .frame_rate(motion::LOOP_FPS)
    };
    let stroke = (side * 0.13).max(2.0);
    let r = (side - stroke) / 2.0;
    // Busy, with no extent: a progress bar with no value to screen readers
    // (docs/accessibility: states such as busy are exposed, not only drawn).
    view()
        .size(px(side))
        .role(AccessibilityRole::Progressbar)
        .label("Loading")
        .animation(animation)
        .child(
            canvas(move || {
                let c = side / 2.0;
                let top = -std::f32::consts::FRAC_PI_2;
                Painter::new()
                    .stroke_color(pick(theme().primary.opacity(0.16)))
                    .line_width(stroke)
                    .begin_path()
                    .arc(c, c, r, 0.0, std::f32::consts::TAU)
                    .stroke()
                    .stroke_color(pick(theme().primary))
                    .line_cap(nsh_core::canvas::LineCap::Round)
                    .begin_path()
                    .arc(c, c, r, top, top + std::f32::consts::PI * 0.62)
                    .stroke()
            })
            .size_full(),
        )
}

/// A placeholder in the shape of what is loading, gently pulsing (still
/// with reduced motion): one shape on its own. Several shapes standing for
/// one thing go in a [`skeleton_of`], which pulses them together.
pub fn skeleton(width: Option<f32>, height: f32, radius: f32) -> View {
    pulsing(bone(width, height, radius))
}

/// One shape of a placeholder, still: the muted color, `width` (`None`:
/// what is left), `height`, `radius`.
pub fn bone(width: Option<f32>, height: f32, radius: f32) -> View {
    let v = view()
        .h(px(height))
        .rounded(px(radius))
        .bg(move || theme().muted)
        .accessible(false);
    match width {
        Some(w) => v.w(px(w)),
        None => v.flex_1(),
    }
}

/// `v` pulsing gently, once for all its shapes (still with reduced motion).
fn pulsing(v: View) -> View {
    if reduce_motion() {
        v
    } else {
        v.animation(
            KeyframeAnimation::new(Keyframes::Pulse)
                .duration(motion::PULSE)
                .frame_rate(motion::LOOP_FPS),
        )
    }
}

/// What is loading, drawn in its own shape (`content`, made of [`bone`]s
/// in the layout of what comes), pulsing as one; `label` to screen readers
/// ("Loading apps"), as one element.
pub fn skeleton_of(label: &'static str, content: View) -> View {
    pulsing(
        view()
            .label(label)
            .role(AccessibilityRole::Progressbar)
            .child(content),
    )
}

/// A line of text standing in for words of `size` (`ui::size`): a bar of
/// the words' height in a box of the line's, so rows keep their height.
/// `share`: how much of the room it takes (names differ in length).
pub fn text_bone(size: f32, share: f32) -> View {
    let line = (size * 1.3).round();
    let share = share.clamp(0.1, 1.0);
    view()
        .h(px(line))
        .flex_row()
        .items_center()
        .child(
            bone(None, (size * 0.72).round(), (size * 0.36).round())
                .flex_grow(share)
                .basis(px(0.0)),
        )
        .child(view().flex_grow(1.0 - share).basis(px(0.0)))
}

/// What a row of a list looks like while it loads, as the rows it stands
/// for draw it.
#[derive(Clone, Copy, Debug)]
pub struct RowShape {
    /// The picture's side and its corners' radius.
    pub picture: f32,
    pub picture_radius: f32,
    /// The row's least height and its side padding.
    pub min_h: f32,
    pub inset: f32,
    /// The name's size and the line's under it (`ui::size`).
    pub title: f32,
    pub detail: f32,
    /// A tick at the row's end (rows that are chosen).
    pub tick: bool,
}

/// How much of the room each placeholder name takes, row after row, so
/// they read as different names.
const NAME_SHARES: [f32; 5] = [0.62, 0.45, 0.74, 0.52, 0.68];
const DETAIL_SHARES: [f32; 5] = [0.38, 0.5, 0.3, 0.44, 0.34];

/// One row in `shape`, the `i`th (its name's length varies).
pub fn skeleton_row(shape: RowShape, i: usize) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(shape.inset))
        .py(px(space::S))
        .min_h(px(shape.min_h))
        .child(bone(
            Some(shape.picture),
            shape.picture,
            shape.picture_radius,
        ))
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(text_bone(shape.title, NAME_SHARES[i % NAME_SHARES.len()]))
                .child(text_bone(
                    shape.detail,
                    DETAIL_SHARES[i % DETAIL_SHARES.len()],
                )),
        )
        .children(shape.tick.then(|| {
            view()
                .size(px(26.0))
                .rounded(px(radius::FULL))
                .border_2()
                .border_color(move || theme().muted)
        }))
}

/// `n` rows in `shape`, separated as the list separates them (`separator`:
/// the inset of the line between rows; `None`: none).
pub fn skeleton_rows(shape: RowShape, n: usize, separator: Option<f32>) -> Vec<View> {
    let mut rows = Vec::with_capacity(n * 2);
    for i in 0..n {
        if i > 0
            && let Some(inset) = separator
        {
            rows.push(super::separator(inset));
        }
        rows.push(skeleton_row(shape, i));
    }
    rows
}

/// A grid of square tiles loading: `rows` rows of `columns` tiles of
/// `side`, `gap` apart, as a photo grid draws them.
pub fn skeleton_tiles(columns: u32, rows: u32, side: f32, gap: f32) -> View {
    view().gap(px(gap)).children((0..rows).map(|_| {
        view()
            .flex_row()
            .gap(px(gap))
            .children((0..columns).map(|_| bone(Some(side), side, 0.0)))
    }))
}

/// A QR code loading: a square of `side` with the three corner marks
/// every QR code has, so what comes is plain before it is drawn.
pub fn skeleton_qr(side: f32) -> View {
    let mark = (side * 0.2).round();
    let ring = (mark / 7.0).max(2.0);
    let corner = |top: bool, left: bool| {
        let v = view()
            .absolute()
            .size(px(mark))
            .rounded(px(mark * 0.22))
            .border(px(ring))
            .border_color(move || theme().muted_foreground.opacity(0.22))
            .items_center()
            .justify_center()
            .child(
                view()
                    .size(px(mark * 0.42))
                    .rounded(px(mark * 0.1))
                    .bg(move || theme().muted_foreground.opacity(0.22)),
            );
        let inset = px(side * 0.07);
        let v = if top { v.top(inset) } else { v.bottom(inset) };
        if left { v.left(inset) } else { v.right(inset) }
    };
    skeleton_of(
        "Loading the QR code",
        view()
            .size(px(side))
            .rounded(px(radius::lg()))
            .bg(move || theme().muted)
            .child(corner(true, true))
            .child(corner(true, false))
            .child(corner(false, true)),
    )
}

/// A QR code drawn dark on light whatever the appearance (`qr-dark` on
/// `qr-light`), as scanners read best.
pub fn qr(width: usize, modules: Vec<bool>, side: f32) -> impl IntoElement {
    let quiet = 2.0;
    let total = width as f32 + quiet * 2.0;
    let mut path = String::with_capacity(modules.len() * 8);
    for (i, dark) in modules.iter().enumerate() {
        if *dark {
            let x = (i % width) as f32 + quiet;
            let y = (i / width) as f32 + quiet;
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    let scale = side / total;
    view()
        .size(px(side))
        .bg(|| token("qr-light", theme().background))
        .rounded(px(radius::lg()))
        .label("QR code invitation")
        .child(
            canvas(move || {
                Painter::new()
                    .scale(scale, scale)
                    .fill_color(pick(token("qr-dark", theme().foreground)))
                    .fill_svg(&path)
            })
            .size_full(),
        )
}
