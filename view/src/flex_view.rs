//! The Flex screens' top part (VFO scale, band and mode pills, frequency)
//! and the panadapter strip of Flex TRX, as plain drawing code so
//! `tools/render` can show them before they are flashed.

use core::fmt::Write as _;

use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Line, PrimitiveStyle, Rectangle, Triangle},
};
use heapless::String;
use u8g2_fonts::types::HorizontalAlignment as H;

use crate::theme::*;

// VFO scale: ticks on the rim over +-SCALE_HALF degrees from 12 o'clock.
const CX: f32 = 180.0;
const CY: f32 = 180.0;
pub const SCALE_HALF: f32 = 100.0;
/// Degrees between labelled (major) ticks; 5 minor ticks per major.
pub const MAJOR_DEG: f32 = 24.0;

/// What the top of a Flex page shows.
pub struct Top<'a> {
    /// The radio's frequency (0 = not known yet).
    pub freq_hz: u32,
    /// The frequency the scale shows, x16 (it glides to `freq_hz`).
    pub disp_x16: i64,
    /// The tuning step in use, Hz.
    pub step_hz: u32,
    pub band: &'a str,
    pub mode: &'a str,
}

/// Label for a major tick: as many digits as the spacing needs.
fn scale_label(l: &mut String<12>, hz: u32, major: u32) {
    let khz = (hz / 1_000) % 1_000;
    let _ = match major {
        0..=999 => write!(l, "{khz:03}.{}", (hz / 100) % 10),
        1_000..=99_999 => write!(l, "{khz:03}"),
        _ => write!(l, "{}.{:03}", hz / 1_000_000, khz),
    };
}

/// Rim ticks for the frequencies either side of the shown one. The major
/// spacing is ten tuning steps, so the scale moves a fixed amount per
/// detent at every step size.
fn scale<D: Target>(fb: &mut D, t: &Top) {
    if t.freq_hz == 0 || t.disp_x16 == 0 {
        return;
    }
    let major = t.step_hz.max(1) as i64 * 10;
    let minor = major / 5;
    let disp = t.disp_x16 as f32 / 16.0; // f32 is fine for an angle
    let deg_per_hz = MAJOR_DEG / major as f32;
    let span_hz = (SCALE_HALF / deg_per_hz) as i64;
    let d = t.disp_x16 / 16;
    let mut f = (d - span_hz).div_euclid(minor) * minor;
    while f <= d + span_hz + minor {
        let ang = (f as f32 - disp) * deg_per_hz;
        if ang.abs() <= SCALE_HALF {
            let is_major = f.rem_euclid(major) == 0;
            // Fade towards the ends of the scale.
            let near = 1.0 - ang.abs() / SCALE_HALF;
            let (r_in, col, wid) = if is_major {
                (150.0, if near > 0.35 { MUTED } else { DIM }, 2)
            } else {
                (162.0, if near > 0.35 { DIM } else { FAINT }, 1)
            };
            let a = ang.to_radians();
            let (s, c) = (libm::sinf(a), libm::cosf(a));
            let p0 = Point::new((CX + 174.0 * s) as i32, (CY - 174.0 * c) as i32);
            let p1 = Point::new((CX + r_in * s) as i32, (CY - r_in * c) as i32);
            let _ = Line::new(p0, p1).into_styled(PrimitiveStyle::with_stroke(col, wid)).draw(fb);
            // Labels on majors, upright, clear of the pointer.
            if is_major && ang.abs() > 7.0 && ang.abs() < 80.0 {
                let lp = Point::new((CX + 134.0 * s) as i32, (CY - 134.0 * c) as i32 + 5);
                let mut l: String<12> = String::new();
                scale_label(&mut l, f as u32, major as u32);
                text(fb, &F_SCALE, &l, lp.x, lp.y, if near > 0.35 { MUTED } else { DIM });
            }
        }
        f += minor;
    }
    // Pointer: a bright index line at 12 o'clock and a teal notch.
    let _ = Line::new(Point::new(180, 4), Point::new(180, 36)).into_styled(PrimitiveStyle::with_stroke(ACCENT, 3)).draw(fb);
    let _ = Triangle::new(Point::new(180, 40), Point::new(172, 52), Point::new(188, 52))
        .into_styled(PrimitiveStyle::with_fill(ACCENT))
        .draw(fb);
}

/// Scale, band and mode pills, and the frequency on one line.
pub fn top<D: Target>(fb: &mut D, t: &Top) {
    scale(fb, t);
    pill(fb, 116, 74, 60, t.band, BLUE_BG, BLUE);
    pill(fb, 184, 74, 60, t.mode, ACCENT_BG, ACCENT);
    if t.freq_hz == 0 {
        text(fb, &F_BIG, "--.---", 180, 160, DIM);
    } else {
        freq_line(fb, t.freq_hz, 160);
    }
}

/// The frequency on one line: "14.200" big, ".000" smaller after it on the
/// same baseline `y`, the pair centred. (Under the frequency the Hz digits
/// read like a bandwidth: Manoj, 2026-11-26; on both Flex screens.)
fn freq_line<D: Target>(fb: &mut D, hz: u32, y: i32) {
    let mut f: String<12> = String::new();
    let _ = write!(f, "{}.{:03}", hz / 1_000_000, (hz / 1_000) % 1_000);
    let mut h: String<6> = String::new();
    let _ = write!(h, ".{:03}", hz % 1_000);
    let (wf, wh) = (width(&F_BIG, &f), width(&F_SUB, &h));
    let x0 = 180 - (wf + 2 + wh) / 2;
    text_at(fb, &F_BIG, &f, x0, y, FG, H::Left);
    text_at(fb, &F_SUB, &h, x0 + wf + 2, y, ACCENT, H::Left);
}

// ---- The panadapter strip (Flex TRX, TUNE page) -------------------------

/// Points across: the radio is asked for this many (`xpixels`), one per
/// screen column of the background picture.
pub const PAN_W: usize = 360;
/// Panadapter spans the ZOOM page steps through (Hz) and their names.
pub const SPANS: [u32; 6] = [12_000, 24_000, 48_000, 96_000, 192_000, 384_000];
pub const SPAN_NAMES: [&str; 6] = ["12 kHz", "24 kHz", "48 kHz", "96 kHz", "192 kHz", "384 kHz"];
/// The span a new session starts with (48 kHz, as before ZOOM).
pub const SPAN_DEFAULT: usize = 2;
/// Rows the radio is asked for (`ypixels`): the level's resolution.
pub const PAN_LEVELS: i32 = 200;
/// Points the small strip shows (every third of the radio's two).
pub const STRIP_W: usize = 240;
/// The strip, between the frequency and the page bar.
pub const PAN_X: i32 = 60;
pub const PAN_Y: i32 = 212;
pub const PAN_H: i32 = 50;
/// The last row the strip uses (for partial redraws).
pub const PAN_END: usize = (PAN_Y + PAN_H + 2) as usize;

/// One frame of the radio's panadapter.
pub struct Pan<'a> {
    /// A y pixel per point as the radio sends it: 0 = top (strongest),
    /// `PAN_LEVELS - 1` = bottom.
    pub bins: &'a [u8],
    /// The strip's centre and width, Hz.
    pub center_hz: u32,
    pub span_hz: u32,
    /// Our slice, and its filter's edges relative to it, Hz.
    pub freq_hz: u32,
    pub filter: (i32, i32),
    /// Top-left note (the tuning step) and top-right note (the PTT hint).
    pub left: &'a str,
    pub right: &'a str,
    pub right_colour: Rgb565,
}

/// The strip: dark panel, the filter's passband as a lighter band, the
/// spectrum filled sky blue with a bright edge, and the tuned frequency as
/// a teal line.
pub fn pan<D: Target>(fb: &mut D, p: &Pan) {
    let (x0, y0, w, h) = (PAN_X, PAN_Y, STRIP_W as i32, PAN_H);
    let _ = Rectangle::new(Point::new(x0, y0), Size::new(w as u32, h as u32)).into_styled(PrimitiveStyle::with_fill(P_PANEL)).draw(fb);
    // Frequency -> x. The span is never 0 in use.
    let span = p.span_hz.max(1) as i64;
    let x_of = |hz: i64| -> i32 { x0 + (((hz - p.center_hz as i64) * w as i64) / span) as i32 + w / 2 };
    let fx = x_of(p.freq_hz as i64);
    // Passband.
    let (lo, hi) = (x_of(p.freq_hz as i64 + p.filter.0 as i64), x_of(p.freq_hz as i64 + p.filter.1 as i64));
    let (lo, hi) = (lo.clamp(x0, x0 + w), hi.clamp(x0, x0 + w));
    if hi > lo {
        let _ = Rectangle::new(Point::new(lo, y0), Size::new((hi - lo) as u32, h as u32))
            .into_styled(PrimitiveStyle::with_fill(mix(P_PANEL, ACCENT, 46)))
            .draw(fb);
    }
    // Spectrum: a filled column per point, a brighter pixel pair on top.
    let fill = tint(P_SKY, 38);
    let n = p.bins.len().max(1);
    for x in x0..x0 + w {
        let b = p.bins.get(((x - x0) as usize * n) / w as usize).copied().unwrap_or(255);
        let top = (b as i32 * h / PAN_LEVELS).clamp(0, h - 1);
        let col_h = h - top;
        if col_h > 0 {
            let _ = Rectangle::new(Point::new(x, y0 + top), Size::new(1, col_h as u32)).into_styled(PrimitiveStyle::with_fill(fill)).draw(fb);
            let _ = Rectangle::new(Point::new(x, y0 + top), Size::new(1, col_h.min(2) as u32)).into_styled(PrimitiveStyle::with_fill(P_SKY)).draw(fb);
        }
    }
    // The tuned frequency.
    if (x0..x0 + w).contains(&fx) {
        let _ = Line::new(Point::new(fx, y0), Point::new(fx, y0 + h - 1)).into_styled(PrimitiveStyle::with_stroke(ACCENT, 1)).draw(fb);
    }
    // Frame, then the notes over it.
    rbox_line(fb, x0 - 1, y0 - 1, w as u32 + 2, h as u32 + 2, 3, P_EDGE, 1);
    if !p.left.is_empty() {
        text_at(fb, &F_TINY, p.left, x0 + 5, y0 + 11, MUTED, H::Left);
    }
    if !p.right.is_empty() {
        text_at(fb, &F_TINY, p.right, x0 + w - 5, y0 + 11, p.right_colour, H::Right);
    }
}

// ---- Flex TRX over the background picture (as the UberSDR screen) -------

/// The frequency's touch zone in this layout (tap = step, hold = talk).
pub const BG_FREQ_Y0: i32 = 56;
pub const BG_FREQ_Y1: i32 = 150;

/// A dark plate so text reads over the spectrum or waterfall.
fn plate<D: Target>(fb: &mut D, cx: i32, y: i32, w: i32, h: u32) {
    rbox(fb, cx - w / 2, y, w as u32, h, h / 2, P_DARK);
    rbox_line(fb, cx - w / 2, y, w as u32, h, h / 2, P_EDGE, 1);
}

/// Band and mode pills and the frequency, over the spectrum half of the
/// picture. No tick scale: the picture's own frequency scale is under it.
pub fn top_bg<D: Target>(fb: &mut D, t: &Top) {
    pill(fb, 116, 22, 60, t.band, BLUE_BG, BLUE);
    pill(fb, 184, 22, 60, t.mode, ACCENT_BG, ACCENT);
    if t.freq_hz == 0 {
        text(fb, &F_BIG, "--.---", 180, 108, DIM);
    } else {
        freq_line(fb, t.freq_hz, 108);
    }
}

/// The TALK button (Flex TRX, voice modes): x, y, width, height. The same
/// place on every layout, and where the mic TX screen has STOP. Tap to
/// talk, tap to stop: a hand on the dial while talking shadows its antenna
/// (the signal fell to -87 dBm and the audio broke up, 2026-11-26), and a
/// slow press on the frequency used to key the radio by accident.
pub const TALK: (i32, i32, i32, i32) = (110, 220, 140, 38);
/// Where a tap counts as the button (his touches land low and wide).
pub const TALK_ZONE: (i32, i32, i32, i32) = (96, 208, 168, 58);

/// TALK: dark with a red outline and a red dot. `stop`: solid red, STOP.
pub fn talk_button<D: Target>(fb: &mut D, stop: bool) {
    let (x, y, w, h) = TALK;
    let r = h as u32 / 2;
    if stop {
        rbox(fb, x, y, w as u32, h as u32, r, BAD);
        text(fb, &F_PAGE, "STOP", x + w / 2, y + 27, FG);
    } else {
        rbox(fb, x, y, w as u32, h as u32, r, P_DARK);
        rbox_line(fb, x, y, w as u32, h as u32, r, BAD, 2);
        let tw = width(&F_PAGE, "TALK");
        let x0 = x + (w - tw - 22) / 2;
        let _ = embedded_graphics::primitives::Circle::with_center(Point::new(x0 + 7, y + h / 2), 14)
            .into_styled(PrimitiveStyle::with_fill(BAD))
            .draw(fb);
        text_at(fb, &F_PAGE, "TALK", x0 + 22, y + 27, FG, H::Left);
    }
}

/// The dial lock (TUNE page, both Flex screens): centre x, y and radius.
/// Left of TALK, on the same line. Locked, the knob does not tune and a
/// tap on the frequency does not change the step; TALK, the page bar and
/// the other pages work as always (Manoj, 2026-11-26: "a dial lock to
/// avoid accidental tuning; ptt should work").
pub const LOCK: (i32, i32, i32) = (74, 239, 19);
/// Where a tap counts as the lock (his touches land low and wide).
pub const LOCK_ZONE: (i32, i32, i32, i32) = (44, 208, 58, 58);

/// The lock button: a padlock in a ring; closed and sky blue when locked.
pub fn lock_button<D: Target>(fb: &mut D, locked: bool) {
    use embedded_graphics::primitives::{Arc, Circle};
    let (cx, cy, r) = LOCK;
    let (ring, ink) = if locked { (P_SKY, P_DARK) } else { (P_EDGE, TEXT2) };
    let fill = if locked { P_SKY } else { P_DARK };
    let _ = Circle::with_center(Point::new(cx, cy), (r * 2) as u32).into_styled(PrimitiveStyle::with_fill(fill)).draw(fb);
    let _ = Circle::with_center(Point::new(cx, cy), (r * 2) as u32).into_styled(PrimitiveStyle::with_stroke(if locked { P_SKY } else { ring }, 2)).draw(fb);
    // Shackle: a half ring over the body; swung open to the right when
    // unlocked.
    let sx = if locked { cx } else { cx + 5 };
    let _ = Arc::with_center(Point::new(sx, cy - 3), 11, 0.0.deg(), -180.0.deg()).into_styled(PrimitiveStyle::with_stroke(ink, 2)).draw(fb);
    let _ = Rectangle::new(Point::new(sx - 6, cy - 3), Size::new(2, if locked { 3 } else { 1 })).into_styled(PrimitiveStyle::with_fill(ink)).draw(fb);
    let _ = Rectangle::new(Point::new(sx + 4, cy - 3), Size::new(2, 3)).into_styled(PrimitiveStyle::with_fill(ink)).draw(fb);
    // Body.
    rbox(fb, cx - 8, cy, 16, 11, 2, ink);
}

/// The TUNE page over the waterfall: the step (or LOCKED) on a dark plate,
/// the lock button, and the TALK button where the mic may key the radio.
pub fn notes_bg<D: Target>(fb: &mut D, step: &str, talk: bool, locked: bool) {
    let (t, c) = if locked { ("LOCKED", P_SKY) } else { (step, TEXT2) };
    let w = width(&F_SMALL, t) + 24;
    plate(fb, 180, 186, w, 24);
    text(fb, &F_SMALL, t, 180, 203, c);
    lock_button(fb, locked);
    if talk {
        talk_button(fb, false);
    }
}

/// The plate behind the other pages' control (volume bar, band and mode
/// carousels) when the picture is behind them.
pub fn control_plate<D: Target>(fb: &mut D) {
    rbox(fb, 64, 212, 232, 52, 14, P_DARK);
    rbox_line(fb, 64, 212, 232, 52, 14, P_EDGE, 1);
}
