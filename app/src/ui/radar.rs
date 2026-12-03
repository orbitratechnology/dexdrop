//! The radar: this device in the middle, the devices around it on rings by
//! how close they are (Home), or by how far their files have gone (a send
//! to several devices). A light sweep turns round it and waves go out from
//! the middle while it looks; with reduced motion the rings stay still.

use nsh_base::theme;
use nsh_core::{
    canvas::CanvasGradient,
    element::PointerEvents,
    geometry::{Percentage, Radians},
    prelude::*,
};

use super::*;

/// The rings' radii, as fractions of the radar's: held close, in the
/// room, further. Their place leaves room for an [`ORBITER`] on the outer
/// ring inside the radar's square.
pub const ORBITS: [f32; 3] = [0.45, 0.66, 0.84];

/// The diameter of a device's avatar on the radar.
pub const ORBITER: f32 = 44.0;

/// How long the sweep takes to go round once.
pub const SWEEP: f32 = 4_000.0;

/// The radar's side on this window: the page's width, at most 340 pt and
/// at most 38% of the window's height (so the list under it starts on the
/// first screen of a short phone), at least 240.
pub fn radar_side() -> f32 {
    let window = nsh_core::element::window();
    (window.width.0 - 2.0 * PHONE_GUTTER)
        .min(window.height.0 * 0.38)
        .clamp(240.0, 340.0)
}

/// Where a device sits on the radar: a ring (0, held close, to 2) and an
/// angle (radians, clockwise from 3 o'clock).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orbit {
    pub ring: usize,
    pub angle: f32,
}

/// The angles of `count` devices sharing `ring`: spread evenly, each ring
/// turned a little from the one inside it so devices on neighbouring rings
/// do not line up. The first sits at the top left, where the eye starts.
pub fn spread(ring: usize, index: usize, count: usize) -> f32 {
    let turn = std::f32::consts::TAU;
    let start = -turn * 0.375 + ring as f32 * turn / 7.0;
    start + index as f32 * turn / count.max(1) as f32
}

/// How many devices a ring holds before they would touch.
pub fn ring_room(side: f32, ring: usize) -> usize {
    let r = side / 2.0 * ORBITS[ring.min(ORBITS.len() - 1)];
    ((std::f32::consts::TAU * r) / (ORBITER + space::S))
        .floor()
        .max(1.0) as usize
}

/// The radar `side` across: its rings, the sweep and waves while
/// `looking`, `center` in the middle (this device) and `items` placed with
/// [`orbiting`].
pub fn radar_field(
    side: f32,
    looking: impl Fn() -> bool + Copy + 'static,
    center: impl IntoElement,
    items: impl IntoElement,
) -> View {
    let half = side / 2.0;
    view()
        .test_id("radar")
        .size(px(side))
        .self_center()
        .items_center()
        .justify_center()
        // The rings: a faint disc, the inner ring dashed (held close is a
        // different thing from being in the room).
        .child(
            canvas(move || {
                let edge = pick(theme().foreground);
                let tint = pick(theme().primary);
                let dashed = [px(4.0), px(4.0)];
                let mut p = Painter::new()
                    .fill_style(
                        CanvasGradient::radial(
                            point(px(half), px(half)),
                            px(0.0),
                            point(px(half), px(half)),
                            px(half),
                        )
                        .add_color_stop(Percentage(0.0), tint.opacity(0.10))
                        .add_color_stop(Percentage(1.0), tint.opacity(0.02)),
                    )
                    .begin_path()
                    .arc(half, half, half - 1.0, 0.0, std::f32::consts::TAU)
                    .fill()
                    .line_width(1.0);
                for (i, f) in ORBITS.iter().enumerate() {
                    p = p
                        .stroke_color(edge.opacity(0.16 - i as f32 * 0.03))
                        .line_dash(if i == 0 { &dashed } else { &[] })
                        .begin_path()
                        .arc(half, half, half * f, 0.0, std::f32::consts::TAU)
                        .stroke();
                }
                p
            })
            .absolute()
            .size_full()
            .accessible(false)
            .pointer_events(PointerEvents::None),
        )
        // While it looks: a sweep turning, and waves out of the middle.
        .child(when(
            move || looking() && !reduce_motion(),
            move || {
                view()
                    .test_id("radar-motion")
                    .absolute()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .accessible(false)
                    .pointer_events(PointerEvents::None)
                    .child(sweep(side))
                    .child(wave(side, 0.0))
                    .child(wave(side, motion::PING / 2.0))
            },
        ))
        .child(center)
        .child(view().absolute().top_0().left_0().size_full().child(items))
}

/// A theme color as the current appearance shows it (for drawing).
fn pick(color: AdaptiveColor) -> Hsla {
    if dark() { color.dark } else { color.light }
}

/// The sweep: a wedge fading behind its edge, turning once in [`SWEEP`].
fn sweep(side: f32) -> View {
    let half = side / 2.0;
    view()
        .absolute()
        .size_full()
        .animation(
            KeyframeAnimation::new(Keyframes::Spin)
                .duration(SWEEP)
                .frame_rate(motion::LOOP_FPS),
        )
        .child(
            canvas(move || {
                let tint = pick(theme().primary);
                // A conic gradient from the edge (3 o'clock) back 70°.
                let wedge = std::f32::consts::TAU * 70.0 / 360.0;
                Painter::new()
                    .fill_style(
                        CanvasGradient::conic(Radians(-wedge), point(px(half), px(half)))
                            .add_color_stop(Percentage(0.0), tint.opacity(0.0))
                            .add_color_stop(Percentage(70.0 / 360.0), tint.opacity(0.22))
                            .add_color_stop(Percentage(70.5 / 360.0), tint.opacity(0.0)),
                    )
                    .begin_path()
                    .move_to(half, half)
                    .arc(half, half, half - 1.0, -wedge, 0.0)
                    .close_path()
                    .fill()
            })
            .size_full(),
        )
}

/// A wave going out of the middle and fading.
fn wave(side: f32, delay: f32) -> View {
    let d = side * ORBITS[0];
    view()
        .absolute()
        .size(px(d))
        .rounded(px(d / 2.0))
        .border_2()
        .border_color(move || theme().primary.opacity(0.25))
        .animation(
            KeyframeAnimation::new(Keyframes::Ping)
                .duration(motion::PING)
                .delay(delay)
                .frame_rate(motion::LOOP_FPS),
        )
}

/// An item on a [`radar_field`] `side` across, `diameter` round, at
/// `orbit()` (hidden while `None`). Placed by its frame, so it glides to a
/// new place on a spring when its orbit changes (NSH's layout animation;
/// it jumps with reduced motion, and on its first place), and zooms in as
/// it appears.
pub fn orbiting(
    side: f32,
    diameter: f32,
    orbit: impl Fn() -> Option<Orbit> + 'static,
    child: impl IntoElement,
) -> View {
    let region = element_ref();
    let at = signal::<Option<(f32, f32)>>(None);
    effect(move || {
        let to = orbit().map(|o| {
            let r = side / 2.0 * ORBITS[o.ring.min(ORBITS.len() - 1)];
            (
                side / 2.0 + r * o.angle.cos() - diameter / 2.0,
                side / 2.0 + r * o.angle.sin() - diameter / 2.0,
            )
        });
        let was = at.get_untracked();
        if was == to {
            return;
        }
        if was.is_some() && to.is_some() && !reduce_motion() {
            region.animate_layout(nsh_core::element::LayoutTransition::spring(
                nsh_core::element::Spring::new(motion::SLOW).damping_ratio(0.78),
            ));
        }
        at.set(to);
    });
    let pop = motion().entering(MotionPreset::ZoomIn);
    view()
        .element_ref(&region)
        .absolute()
        .size(px(diameter))
        .left(move || -> Length { px(at.get().map_or(0.0, |p| p.0)).into() })
        .top(move || -> Length { px(at.get().map_or(0.0, |p| p.1)).into() })
        .style_when(move || at.get().is_none(), |s| s.opacity(0.0))
        .child(view().bind_motion(&pop).child(child))
}

/// A progress arc along the radar's edge, from 12 o'clock clockwise: how
/// far a send to several devices has gone. Read as a progress bar named
/// `label`; it eases to each new value.
pub fn edge_progress(
    side: f32,
    label: &'static str,
    value: impl Fn() -> f64 + Copy + 'static,
) -> View {
    let stroke = 6.0;
    let r = side / 2.0 - stroke / 2.0 - 1.0;
    view()
        .absolute()
        .top_0()
        .left_0()
        .size(px(side))
        .role(nsh_core::element::AccessibilityRole::Progressbar)
        .label(label)
        .accessibility_value(move || {
            Some(nsh_core::AccessibilityValue {
                min: Some(0.0),
                max: Some(100.0),
                now: Some((value().clamp(0.0, 1.0) * 100.0).round() as f32),
                text: None,
            })
        })
        .pointer_events(PointerEvents::None)
        .child(
            canvas(move || {
                let fraction = value().clamp(0.0, 1.0) as f32;
                let top = -std::f32::consts::FRAC_PI_2;
                let mut p = Painter::new()
                    .stroke_color(pick(theme().primary.opacity(0.14)))
                    .line_width(stroke)
                    .begin_path()
                    .arc(side / 2.0, side / 2.0, r, 0.0, std::f32::consts::TAU)
                    .stroke();
                if fraction > 0.0 {
                    p = p
                        .stroke_color(pick(theme().primary))
                        .line_cap(nsh_core::canvas::LineCap::Round)
                        .begin_path()
                        .arc(
                            side / 2.0,
                            side / 2.0,
                            r,
                            top,
                            top + fraction * std::f32::consts::TAU,
                        )
                        .stroke();
                }
                p
            })
            .size_full(),
        )
}

/// A device's avatar on a radar with its own progress around it: a thin
/// ring filling as its files go, a check when they arrived, a mark when
/// they could not.
pub fn orbiter_progress(
    face: impl IntoElement,
    value: impl Fn() -> f64 + Copy + 'static,
    mark: impl Fn() -> Option<(Icon, Tone)> + Copy + 'static,
) -> View {
    let side = ORBITER + 8.0;
    let stroke = 3.0;
    let r = side / 2.0 - stroke / 2.0;
    view()
        .size(px(side))
        .items_center()
        .justify_center()
        .accessible(false)
        .child(
            canvas(move || {
                let fraction = value().clamp(0.0, 1.0) as f32;
                let top = -std::f32::consts::FRAC_PI_2;
                let tone = mark().map_or(Tone::Accent, |(_, t)| t);
                let c = side / 2.0;
                let mut p = Painter::new()
                    .fill_color(pick(surface()))
                    .begin_path()
                    .arc(c, c, side / 2.0, 0.0, std::f32::consts::TAU)
                    .fill()
                    .stroke_color(pick(theme().muted))
                    .line_width(stroke)
                    .begin_path()
                    .arc(c, c, r, 0.0, std::f32::consts::TAU)
                    .stroke();
                if fraction > 0.0 {
                    p = p
                        .stroke_color(pick(tone_color(tone)))
                        .line_cap(nsh_core::canvas::LineCap::Round)
                        .begin_path()
                        .arc(c, c, r, top, top + fraction * std::f32::consts::TAU)
                        .stroke();
                }
                p
            })
            .absolute()
            .size_full(),
        )
        .child(face)
        .child(dynamic(move || {
            mark().map(|(i, tone)| {
                view()
                    .absolute()
                    .right(px(-2.0))
                    .top(px(-2.0))
                    .size(px(20.0))
                    .rounded(px(radius::FULL))
                    .items_center()
                    .justify_center()
                    .bg(move || tone_color(tone))
                    .border(px(2.0))
                    .border_color(surface)
                    .child(icon(i, 11.0, move || theme().primary_foreground))
            })
        }))
}
