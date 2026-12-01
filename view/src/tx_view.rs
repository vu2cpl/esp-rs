//! TX screen: shown over any page while transmitting (above the page bar,
//! which stays). Colours follow Manoj's own Mac apps:
//! - LP-700-App: average power cyan, peak orange; SWR green to 1.5, yellow
//!   to 2.0, red above (its numeric tint and bar).
//! - MacExpert (SPE): neutral grey panels, white big number with a grey
//!   unit, power bar cyan -> green -> yellow -> orange -> red, cyan chips.
//! Apple's dark-mode system colours, as those apps show them.

use core::fmt::Write as _;

use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Circle, Line, PrimitiveStyle, Rectangle},
};
use heapless::String;
use u8g2_fonts::types::HorizontalAlignment as H;

use crate::theme::*;

const fn hex(v: u32) -> Rgb565 {
    Rgb565::new(((v >> 19) & 0x1f) as u8, ((v >> 10) & 0x3f) as u8, ((v >> 3) & 0x1f) as u8)
}

// macOS dark-mode system colours.
pub const A_CYAN: Rgb565 = hex(0x64d2ff);
pub const A_GREEN: Rgb565 = hex(0x30d158);
pub const A_YELLOW: Rgb565 = hex(0xffd60a);
pub const A_ORANGE: Rgb565 = hex(0xff9f0a);
pub const A_RED: Rgb565 = hex(0xff453a);
/// MacExpert's panels and tracks: white 0.13 / 0.2; labels white 0.5.
pub const G_PANEL: Rgb565 = hex(0x212121);
pub const G_TRACK: Rgb565 = hex(0x333333);
pub const G_LABEL: Rgb565 = hex(0x808080);

/// What the TX screen shows.
#[derive(Clone, Debug, Default)]
pub struct Tx {
    /// Power and SWR (None: no meter answers): the LP-700, else the SPE,
    /// else the radio's own meters; `Lp::src` names which.
    pub lp: Option<Lp>,
    /// SPE amplifier (None: no amp link).
    pub spe: Option<Spe>,
    /// Band, e.g. "20m" (from the radio or the amp).
    pub band: String<8>,
    /// The LP-700 feed is switched off in the menu: no "no meter" note.
    pub lp_off: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Lp {
    /// Where the reading comes from: "LP-700", "SPE" or "RADIO".
    pub src: &'static str,
    pub avg: f32,
    pub peak: f32,
    /// Peak hold: the highest peak of the last few seconds (the big number;
    /// Manoj 2026-11-26, as the LP-700's own PK HOLD).
    pub hold: f32,
    pub swr: f32,
    /// Full scale in watts (the meter's range, or chosen from the peak).
    pub scale: f32,
    /// Alarm or status text from the meter, if any.
    pub alarm: String<24>,
}

#[derive(Clone, Debug, Default)]
pub struct Spe {
    pub oper: bool,
    pub out: f32,
    pub temp: i32,
    /// "L" / "M" / "H".
    pub level: String<4>,
    /// Warning or error text from the amp, if any, in short words.
    pub warn: String<24>,
    /// `warn` is an error (the amp tripped): red bar; a warning is grey.
    pub err: bool,
}

/// A full scale for `w` watts: the first of these above it with headroom.
pub fn scale_for(w: f32) -> f32 {
    const S: [f32; 10] = [10.0, 25.0, 50.0, 100.0, 200.0, 500.0, 750.0, 1000.0, 1500.0, 2000.0];
    S.iter().copied().find(|s| w <= s * 0.9).unwrap_or(3000.0)
}

pub fn swr_colour(s: f32) -> Rgb565 {
    if s >= 2.0 {
        A_RED
    } else if s >= 1.5 {
        A_YELLOW
    } else {
        A_GREEN
    }
}

/// MacExpert's power gradient at `t` (0..1).
pub fn ramp(t: f32) -> Rgb565 {
    const C: [Rgb565; 5] = [A_CYAN, A_GREEN, A_YELLOW, A_ORANGE, A_RED];
    let t = t.clamp(0.0, 1.0) * 4.0;
    let i = (t as usize).min(3);
    mix(C[i], C[i + 1], ((t - i as f32) * 255.0) as u32)
}

// The rim meter: 270 degrees, gap at the bottom (where the page bar is).
// Drawn as short radial strokes, one per degree: an embedded-graphics Arc
// scans its whole bounding square, and 90 of them took ~1 s a frame.
const RIM_A0: f32 = 135.0;
const RIM_SWEEP: f32 = 270.0;
const RIM_R0: f32 = 171.0;
const RIM_R1: f32 = 178.0;

fn spoke<D: Target>(fb: &mut D, deg: f32, r0: f32, r1: f32, c: Rgb565, w: u32) {
    let a = deg.to_radians();
    let (ca, sa) = (libm::cosf(a), libm::sinf(a));
    let p = |r: f32| Point::new(180 + libm::roundf(r * ca) as i32, 180 + libm::roundf(r * sa) as i32);
    let _ = Line::new(p(r0), p(r1)).into_styled(PrimitiveStyle::with_stroke(c, w)).draw(fb);
}

fn rim<D: Target>(fb: &mut D, avg: f32, hold: f32) {
    // The arc is the peak hold (Manoj 2026-11-26: "dial arc still is on avg
    // power"); the average is a cyan tick on it (LP-700-App's avg colour).
    // Half-degree steps: whole degrees left gaps at this radius.
    let n = (RIM_SWEEP * 2.0) as i32;
    let fill = (hold.clamp(0.0, 1.0) * n as f32) as i32;
    for i in 0..=n {
        let c = if i <= fill && fill > 0 { ramp(i as f32 / n as f32) } else { G_TRACK };
        spoke(fb, RIM_A0 + i as f32 * 0.5, RIM_R0, RIM_R1, c, 3);
    }
    if avg > 0.0 {
        let a = RIM_A0 + RIM_SWEEP * avg.clamp(0.0, 1.0);
        spoke(fb, a, RIM_R0 - 7.0, RIM_R1 + 1.0, BG, 7);
        spoke(fb, a, RIM_R0 - 6.0, RIM_R1 + 1.0, A_CYAN, 3);
    }
}

/// A MacExpert-style chip: grey panel, grey label, value in `c`.
fn chip<D: Target>(fb: &mut D, x: i32, y: i32, w: u32, label: &str, value: &str, c: Rgb565) {
    rbox(fb, x, y, w, 40, 10, G_PANEL);
    let cx = x + w as i32 / 2;
    text(fb, &F_TINY, label, cx, y + 13, G_LABEL);
    text(fb, &F_PILL, value, cx, y + 32, c);
}

/// The TX screen, above the page bar (y < 262).
pub fn draw<D: Target>(fb: &mut D, t: &Tx) {
    // Header: red dot, TX, band.
    let mut h: String<20> = String::new();
    let _ = write!(h, "TX  {}", t.band.as_str());
    let w = width(&F_PAGE, &h);
    let x0 = 180 - (w + 18) / 2;
    let _ = Circle::with_center(Point::new(x0 + 6, 40), 12).into_styled(PrimitiveStyle::with_fill(A_RED)).draw(fb);
    text_at(fb, &F_PAGE, &h, x0 + 18, 47, FG, H::Left);

    match &t.lp {
        Some(lp) => {
            rim(fb, lp.avg / lp.scale, lp.hold / lp.scale);
            // Big peak-hold power, white, grey unit.
            // The label says what the big number is and the arc's full
            // scale (it ranges by itself, as the LP-700 and the SPE do).
            let mut l: String<32> = String::new();
            let _ = write!(l, "{}   PEAK HOLD   scale {} W", lp.src, libm::roundf(lp.scale) as i32);
            text(fb, &F_TINY, &l, 180, 68, G_LABEL);
            let mut p: String<8> = String::new();
            let _ = write!(p, "{}", libm::roundf(lp.hold) as i32);
            let pw = width(&F_BIG, &p);
            text_at(fb, &F_BIG, &p, 180 - pw / 2 - 12, 116, FG, H::Left);
            text_at(fb, &F_PAGE, "W", 180 + pw / 2 - 6, 116, G_LABEL, H::Left);
            // Avg cyan, Pk orange (LP-700-App), scale grey.
            let mut a: String<16> = String::new();
            let _ = write!(a, "avg {}", libm::roundf(lp.avg) as i32);
            let mut k: String<16> = String::new();
            let _ = write!(k, "pk {}", libm::roundf(lp.peak) as i32);
            let wa = width(&F_SMALL, &a);
            let wk = width(&F_SMALL, &k);
            let xs = 180 - (wa + 16 + wk) / 2;
            text_at(fb, &F_SMALL, &a, xs, 138, A_CYAN, H::Left);
            text_at(fb, &F_SMALL, &k, xs + wa + 16, 138, A_ORANGE, H::Left);

            // SWR bar 1.0 .. 3.0, ticks at 1.5 and 2.0 (LP-700-App).
            let c = swr_colour(lp.swr);
            let (bx, bw, by) = (84i32, 192u32, 156i32);
            rbox(fb, bx, by, bw, 10, 5, G_TRACK);
            let f = ((lp.swr - 1.0) / 2.0).clamp(0.03, 1.0);
            rbox(fb, bx, by, ((bw as f32) * f) as u32, 10, 5, c);
            for v in [0.25f32, 0.5] {
                let x = bx + (bw as f32 * v) as i32;
                let _ = Rectangle::new(Point::new(x - 1, by - 2), Size::new(2, 14)).into_styled(PrimitiveStyle::with_fill(BG)).draw(fb);
            }
            let mut s: String<16> = String::new();
            let _ = write!(s, "{:.2}", lp.swr);
            text_at(fb, &F_SMALL, "SWR", bx - 8, by + 10, G_LABEL, H::Right);
            text_at(fb, &F_MIDB, &s, bx + bw as i32 + 8, by + 12, c, H::Left);
        }
        None if t.lp_off => {}
        None => {
            text(fb, &F_MID, "no power meter", 180, 120, G_LABEL);
        }
    }

    // SPE row: three chips.
    let y = 184;
    match &t.spe {
        Some(sp) if sp.oper => {
            let mut o: String<12> = String::new();
            let _ = write!(o, "{} W", libm::roundf(sp.out) as i32);
            let mut tc: String<12> = String::new();
            let _ = write!(tc, "{} C", sp.temp);
            chip(fb, 58, y, 76, "SPE", "OPER", A_GREEN);
            chip(fb, 140, y, 84, "OUT", &o, A_CYAN);
            let tcol = if sp.temp >= 70 { A_RED } else if sp.temp >= 55 { A_ORANGE } else { A_CYAN };
            chip(fb, 230, y, 72, "PA", &tc, tcol);
        }
        Some(_) => {
            chip(fb, 58, y, 76, "SPE", "STBY", G_LABEL);
            text_at(fb, &F_SMALL, "amp in standby", 146, y + 25, G_LABEL, H::Left);
        }
        None => {}
    }

    // Alarm across the bottom of the content: the meter's alarm or the
    // amp's error on red; an amp warning (e.g. ATU bypassed) on grey.
    let lp_alarm = t.lp.as_ref().map(|l| l.alarm.as_str()).filter(|s| !s.is_empty());
    let spe = t.spe.as_ref().filter(|s| !s.warn.is_empty()).map(|s| (s.warn.as_str(), s.err));
    let bar = match (lp_alarm, spe) {
        (Some(a), _) => Some((a, A_RED)),
        (None, Some((w, true))) => Some((w, A_RED)),
        (None, Some((w, false))) => Some((w, G_TRACK)),
        _ => None,
    };
    if let Some((a, c)) = bar {
        rbox(fb, 70, 232, 220, 28, 14, c);
        text(fb, &F_PILL, &fit(&F_PILL, a, 200), 180, 251, FG);
    }
}

/// The dial's own transmission (Flex TRX, push-to-talk from its mic)
/// (Manoj, 2026-11-26: "an alternate tx screen, with maybe mic levels and a
/// red tx shown"). Since 2026-12-02 it also shows power and SWR from the
/// LP-700, the SPE or the radio, and which ("i want the indications to show
/// when talk from dial").
#[derive(Clone, Debug, Default)]
pub struct MicTx {
    pub band: String<8>,
    pub mode: String<8>,
    pub freq_hz: u32,
    /// Mic level and peak, dBFS.
    pub rms: f32,
    pub peak: f32,
    /// Seconds on the air, and the limit.
    pub secs: u32,
    pub max_secs: u32,
    /// Part of the mic's audio that left the dial in the last 2 s, percent
    /// (None = not known yet).
    pub sent_pct: Option<u8>,
    /// Power and SWR, as on the TX screen (None: no meter answers).
    pub power: Option<Lp>,
}

/// The mic TX screen, above the page bar (y < 262).
pub fn draw_mic<D: Target>(fb: &mut D, t: &MicTx) {
    // The rim: the power arc when a meter answers, else a red ring (on the
    // air).
    match &t.power {
        Some(p) => rim(fb, p.avg / p.scale, p.hold / p.scale),
        None => {
            for i in 0..=(RIM_SWEEP * 2.0) as i32 {
                spoke(fb, RIM_A0 + i as f32 * 0.5, RIM_R0, RIM_R1, A_RED, 3);
            }
        }
    }
    // Header: red dot, TX, then band and mode, or (when the power takes the
    // middle) the frequency and mode.
    let mut h: String<24> = String::new();
    if t.power.is_some() {
        let _ = write!(h, "TX  {}.{:03} {}", t.freq_hz / 1_000_000, (t.freq_hz / 1_000) % 1_000, t.mode.as_str());
    } else {
        let _ = write!(h, "TX  {} {}", t.band.as_str(), t.mode.as_str());
    }
    let w = width(&F_PAGE, &h);
    let x0 = 180 - (w + 18) / 2;
    let _ = Circle::with_center(Point::new(x0 + 6, 40), 12).into_styled(PrimitiveStyle::with_fill(A_RED)).draw(fb);
    text_at(fb, &F_PAGE, &h, x0 + 18, 47, FG, H::Left);

    if let Some(p) = &t.power {
        // Where the reading comes from, and the big peak-hold power.
        let mut l: String<32> = String::new();
        let _ = write!(l, "{}   PEAK HOLD   scale {} W", p.src, libm::roundf(p.scale) as i32);
        text(fb, &F_TINY, &l, 180, 68, G_LABEL);
        let mut s: String<8> = String::new();
        let _ = write!(s, "{}", libm::roundf(p.hold) as i32);
        let pw = width(&F_BIG, &s);
        text_at(fb, &F_BIG, &s, 180 - pw / 2 - 12, 114, FG, H::Left);
        text_at(fb, &F_PAGE, "W", 180 + pw / 2 - 6, 114, G_LABEL, H::Left);
    } else {
        // The frequency, one line.
        let mut f: String<16> = String::new();
        let _ = write!(f, "{}.{:03}", t.freq_hz / 1_000_000, (t.freq_hz / 1_000) % 1_000);
        text(fb, &F_BIG, &f, 180, 112, FG);
    }

    // Mic level, -60..0 dBFS: sky blue, red when the peak clips; the peak
    // is a white tick.
    let (bx, bw, by, bh) = (70i32, 220u32, 136i32, 16u32);
    rbox(fb, bx, by, bw, bh, bh / 2, G_TRACK);
    let pos = |db: f32| ((db.clamp(-60.0, 0.0) + 60.0) / 60.0 * bw as f32) as i32;
    let lw = pos(t.rms);
    if lw > bh as i32 {
        rbox(fb, bx, by, lw as u32, bh, bh / 2, if t.peak > -3.0 { A_RED } else { P_SKY });
    }
    let px = bx + pos(t.peak).clamp(2, bw as i32 - 3);
    let _ = Rectangle::new(Point::new(px - 1, by - 3), Size::new(3, bh + 6)).into_styled(PrimitiveStyle::with_fill(FG)).draw(fb);
    text_at(fb, &F_SMALL, "MIC", bx, by - 6, G_LABEL, H::Left);
    let mut l: String<16> = String::new();
    let _ = write!(l, "{} dB", libm::roundf(t.rms.max(-99.0)) as i32);
    text_at(fb, &F_SMALL, &l, bx + bw as i32, by - 6, TEXT2, H::Right);

    // Time on the air, and how much of the audio is getting out; with a
    // meter, its SWR first.
    let mut a: String<16> = String::new();
    let _ = write!(a, "{} / {} s", t.secs, t.max_secs);
    let (xa, wa, xs, ws) = if let Some(p) = &t.power {
        let mut s: String<8> = String::new();
        let _ = write!(s, "{:.2}", p.swr);
        chip(fb, 48, 172, 74, "SWR", &s, swr_colour(p.swr));
        (128, 102, 236, 76)
    } else {
        (70, 104, 186, 104)
    };
    chip(fb, xa, 172, wa as u32, "ON AIR", &a, FG);
    let (v, c) = match t.sent_pct {
        Some(p) => {
            let mut v: String<12> = String::new();
            let _ = write!(v, "{p}%");
            (v, if p >= 95 { A_GREEN } else if p >= 80 { FG } else { A_RED })
        }
        None => ("--".try_into().unwrap_or_default(), G_LABEL),
    };
    chip(fb, xs, 172, ws as u32, if t.power.is_some() { "SENT" } else { "AUDIO SENT" }, &v, c);
    crate::flex_view::talk_button(fb, true);
}
