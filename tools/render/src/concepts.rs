//! Second-round layouts in the style learnt from madpsy's UberSDR dial
//! (renderer only, for choosing a direction):
//! - the knob changes a value; a touch makes a choice;
//! - a chip in the rim's bottom gap says what the knob does now;
//! - colour = function; off = outline + faint tint, on = solid, dark text;
//! - the rim arc (270 degrees, gap at the bottom) is the meter for the
//!   knob's value;
//! - choices sit on the circle; one tap applies.

use dial_view::{
    icons::{self, Icon},
    model::{Entity, HaState, Kind},
    theme::{BG, F_BIG, F_MID, F_MIDB, F_PAGE, F_PILL, F_SMALL, F_TINY, Target, fit, mix, rbox, rbox_line, text, text_at, width},
};
use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Arc, Circle, PrimitiveStyle, Rectangle},
};
use u8g2_fonts::types::HorizontalAlignment as H;

const fn hex(v: u32) -> Rgb565 {
    Rgb565::new(((v >> 19) & 0x1f) as u8, ((v >> 10) & 0x3f) as u8, ((v >> 3) & 0x1f) as u8)
}

pub const BGD: Rgb565 = hex(0x05070d);
pub const PANEL: Rgb565 = hex(0x0d1322);
pub const EDGE: Rgb565 = hex(0x1c2740);
pub const TXT: Rgb565 = hex(0xe6ebf5);
pub const DIMT: Rgb565 = hex(0x7a8599);
pub const CYAN: Rgb565 = hex(0x22d3ee);
pub const VIOLET: Rgb565 = hex(0xa78bfa);
pub const GREEN: Rgb565 = hex(0x34d399);
pub const AMBER: Rgb565 = hex(0xfbbf24);
pub const RED: Rgb565 = hex(0xf87171);
pub const BLUE: Rgb565 = hex(0x60a5fa);
pub const PINK: Rgb565 = hex(0xf472b6);

fn tint(c: Rgb565, pct: u32) -> Rgb565 {
    mix(BGD, c, pct * 255 / 100)
}

/// Outlined pill (off) or solid pill (on), text centred.
fn pill<D: Target>(fb: &mut D, x: i32, y: i32, w: u32, h: u32, s: &str, c: Rgb565, on: bool) {
    let r = h / 2;
    if on {
        rbox(fb, x, y, w, h, r, c);
        text(fb, &F_PILL, s, x + w as i32 / 2, y + h as i32 / 2 + 5, BGD);
    } else {
        rbox(fb, x, y, w, h, r, tint(c, 14));
        rbox_line(fb, x, y, w, h, r, c, 2);
        text(fb, &F_PILL, s, x + w as i32 / 2, y + h as i32 / 2 + 5, c);
    }
}

/// The 270-degree rim track with a fill `frac` (0..1) in `c`, and an
/// optional marker.
fn rim<D: Target>(fb: &mut D, frac: f32, c: Rgb565, marker: Option<(f32, Rgb565)>) {
    let tl = Point::new(4, 4);
    let d = 352;
    let _ = Arc::new(tl, d, 135.0.deg(), 270.0.deg()).into_styled(PrimitiveStyle::with_stroke(EDGE, 7)).draw(fb);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let _ = Arc::new(tl, d, 135.0.deg(), (270.0 * f).deg()).into_styled(PrimitiveStyle::with_stroke(c, 7)).draw(fb);
    }
    if let Some((m, mc)) = marker {
        let a = 135.0 + 270.0 * m.clamp(0.0, 1.0);
        let _ = Arc::new(Point::new(10, 10), 340, (a - 2.0).deg(), 4.0.deg()).into_styled(PrimitiveStyle::with_stroke(mc, 13)).draw(fb);
    }
}

/// Rim filled with a green -> amber -> red ramp up to `frac`.
fn rim_ramp<D: Target>(fb: &mut D, frac: f32, marker: Option<(f32, Rgb565)>) {
    let tl = Point::new(4, 4);
    let _ = Arc::new(tl, 352, 135.0.deg(), 270.0.deg()).into_styled(PrimitiveStyle::with_stroke(EDGE, 7)).draw(fb);
    let n = (frac.clamp(0.0, 1.0) * 90.0) as i32;
    for i in 0..n {
        let t = i as f32 / 90.0;
        let c = if t < 0.6 { mix(GREEN, AMBER, (t / 0.6 * 255.0) as u32 / 2) } else { mix(AMBER, RED, ((t - 0.6) / 0.4 * 255.0) as u32) };
        let a = 135.0 + 3.0 * i as f32;
        let _ = Arc::new(tl, 352, a.deg(), 3.6.deg()).into_styled(PrimitiveStyle::with_stroke(c, 7)).draw(fb);
    }
    if let Some((m, mc)) = marker {
        let a = 135.0 + 270.0 * m.clamp(0.0, 1.0);
        let _ = Arc::new(Point::new(10, 10), 340, (a - 2.0).deg(), 4.0.deg()).into_styled(PrimitiveStyle::with_stroke(mc, 13)).draw(fb);
    }
}

/// Header: link dot, label, battery. Top of the glass.
fn header<D: Target>(fb: &mut D, dot: Rgb565, label: &str) {
    let w = width(&F_SMALL, label);
    let x0 = 180 - (w + 40) / 2;
    let _ = Circle::with_center(Point::new(x0 + 4, 30), 8).into_styled(PrimitiveStyle::with_fill(dot)).draw(fb);
    text_at(fb, &F_SMALL, label, x0 + 13, 34, DIMT, H::Left);
    let bx = x0 + 17 + w;
    let _ = Rectangle::new(Point::new(bx, 25), Size::new(18, 10)).into_styled(PrimitiveStyle::with_stroke(DIMT, 1)).draw(fb);
    let _ = Rectangle::new(Point::new(bx + 2, 27), Size::new(11, 6)).into_styled(PrimitiveStyle::with_fill(GREEN)).draw(fb);
    let _ = Rectangle::new(Point::new(bx + 18, 28), Size::new(2, 4)).into_styled(PrimitiveStyle::with_fill(DIMT)).draw(fb);
}

pub const PAGES: [(&str, Rgb565); 5] = [("TUNE", CYAN), ("VOL", GREEN), ("BAND", VIOLET), ("MODE", BLUE), ("HA", AMBER)];

/// The page bar: coloured pills, the current one solid. Same place on
/// every page.
pub fn page_bar<D: Target>(fb: &mut D, cur: usize) {
    for (i, (name, c)) in PAGES.iter().enumerate() {
        let x = 48 + i as i32 * 54;
        let on = i == cur;
        let (w, h, y) = (48u32, 28u32, 254);
        if on {
            rbox(fb, x, y, w, h, 14, *c);
            text(fb, &F_SMALL, name, x + 24, y + 19, BGD);
        } else {
            rbox(fb, x, y, w, h, 14, tint(*c, 10));
            rbox_line(fb, x, y, w, h, 14, tint(*c, 70), 2);
            text(fb, &F_SMALL, name, x + 24, y + 19, *c);
        }
    }
}

/// The chip in the rim's bottom gap: what the knob does now.
fn chip<D: Target>(fb: &mut D, s: &str, c: Rgb565, solid: bool) {
    let w = (width(&F_PILL, s) + 36).clamp(110, 170) as u32;
    pill(fb, 180 - w as i32 / 2, 296, w, 34, s, c, solid);
}

/// Each entity's colour by what it is.
fn colour(e: &Entity) -> Rgb565 {
    match (Icon::of(e), e.kind) {
        (Icon::Bulb, _) => AMBER,
        (Icon::Scene | Icon::Play, _) => VIOLET,
        (Icon::Compass, _) => CYAN,
        (_, Kind::Toggle) => GREEN,
        _ => BLUE,
    }
}

/// Split a name into at most two lines that fit `max` px.
fn two_lines(font: &u8g2_fonts::FontRenderer, s: &str, max: i32) -> (String, String) {
    if width(font, s) <= max {
        return (s.into(), String::new());
    }
    if let Some(i) = s.rfind(' ').filter(|i| width(font, &s[..*i]) <= max).or_else(|| s.find(' ')) {
        return (s[..i].into(), fit(font, &s[i + 1..], max).as_str().into());
    }
    (fit(font, s, max).as_str().into(), String::new())
}

/// Option 1 "Ring": the page's items as round buttons round the circle,
/// each tap toggles; the centre shows the focused item, the knob sets its
/// value (dim, heading) or, with nothing focused, changes page.
pub fn ha_ring<D: Target>(fb: &mut D, h: &HaState, page: usize, focus: Option<usize>, value: Option<i32>) {
    let ents = h.page(page);
    let shown: Vec<&Entity> = ents.iter().filter(|e| !(e.kind == Kind::ReadOnly && e.deg)).take(6).collect();
    let focused = focus.map(|f| shown[f]);
    let frac = match (focused, value) {
        (Some(e), Some(v)) if e.is_compass() => v as f32 / 360.0,
        (Some(_), Some(v)) => v as f32 / 100.0,
        _ => (page as f32 + 1.0) / h.pages.len() as f32,
    };
    let rc = focused.map(colour).unwrap_or(DIMT);
    rim(fb, frac, rc, None);
    header(fb, GREEN, "Flex slice A");

    // Buttons down the left and right sides (top and bottom stay free for
    // the header and the page bar), right side first, top to bottom.
    let n = shown.len();
    let (cx, cy, r) = (180.0f32, 150.0f32, 100.0f32);
    let per_side = n.div_ceil(2).max(1);
    for (i, e) in shown.iter().enumerate() {
        let (side, k) = if i < per_side { (1.0f32, i) } else { (-1.0, i - per_side) };
        let th = if per_side == 1 { 90.0 } else { 38.0 + 104.0 * k as f32 / (per_side - 1) as f32 };
        let t = th.to_radians();
        let p = Point::new((cx + side * r * t.sin()) as i32, (cy - r * t.cos()) as i32);
        let c = colour(e);
        let on = e.is_on() || (e.is_compass());
        let d = 58u32;
        let sel = focus == Some(i);
        if sel {
            let _ = Circle::with_center(p, d + 10).into_styled(PrimitiveStyle::with_stroke(TXT, 2)).draw(fb);
        }
        let (fill, fg) = if on && e.kind == Kind::Toggle { (c, BGD) } else { (tint(c, 14), c) };
        let _ = Circle::with_center(p, d).into_styled(PrimitiveStyle::with_fill(fill)).draw(fb);
        if !(on && e.kind == Kind::Toggle) {
            let _ = Circle::with_center(p, d).into_styled(PrimitiveStyle::with_stroke(c, 2)).draw(fb);
        }
        icons::draw(fb, Icon::of(e), p.x, p.y - 12, fg);
        let (a1, a2) = two_lines(&F_TINY, &e.name, 54);
        if a2.is_empty() {
            text(fb, &F_TINY, &a1, p.x, p.y + 14, fg);
        } else {
            text(fb, &F_TINY, &a1, p.x, p.y + 9, fg);
            text(fb, &F_TINY, &a2, p.x, p.y + 19, fg);
        }
    }

    // Centre.
    let pname = h.pages[page].name.to_uppercase();
    match focused {
        None => {
            text(fb, &F_MIDB, &pname, 180, 148, TXT);
            let mut pos = String::new();
            for i in 0..h.pages.len() {
                pos.push_str(if i == page { "o " } else { ". " });
            }
            dots(fb, h.pages.len(), page, 166);
            chip(fb, "PAGE", DIMT, false);
        }
        Some(e) => {
            text(fb, &F_TINY, &pname, 180, 118, DIMT);
            text(fb, &F_PILL, &fit(&F_PILL, &e.name, 120), 180, 138, TXT);
            let v = value.unwrap_or(0);
            let big = if e.is_compass() { format!("{v}") } else { format!("{v}") };
            text(fb, &F_BIG, &big, 180, 186, colour(e));
            let s = if e.is_compass() { format!("GO {v}") } else { format!("DIM {v}%") };
            chip(fb, &s, colour(e), true);
        }
    }
}

fn dots<D: Target>(fb: &mut D, n: usize, cur: usize, y: i32) {
    let gap = 14;
    let x0 = 180 - gap * (n as i32 - 1) / 2;
    for i in 0..n {
        let (c, d) = if i == cur { (TXT, 8) } else { (EDGE, 6) };
        let _ = Circle::with_center(Point::new(x0 + i as i32 * gap, y), d).into_styled(PrimitiveStyle::with_fill(c)).draw(fb);
    }
}

/// Option 2 "Pills": the page as coloured pill rows; on = solid. The knob
/// scrolls (the rim shows where you are), a tap acts on the pill touched.
pub fn ha_pills<D: Target>(fb: &mut D, h: &HaState, page: usize, first: usize) {
    let ents: Vec<&Entity> = h.page(page).iter().filter(|e| !(e.kind == Kind::ReadOnly && e.deg)).collect();
    let n = ents.len();
    let rows = 4usize;
    let frac = if n <= rows { 1.0 } else { (first + rows) as f32 / n as f32 };
    rim(fb, frac, DIMT, None);
    header(fb, GREEN, "Flex slice A");
    let pname = h.pages[page].name.to_uppercase();
    text(fb, &F_SMALL, &pname, 180, 60, AMBER);
    dots(fb, h.pages.len(), page, 72);
    for (k, e) in ents.iter().skip(first).take(rows).enumerate() {
        let y = 84 + k as i32 * 42;
        let x = 52;
        let w = 256u32;
        let hgt = 36u32;
        let c = colour(e);
        let on = e.is_on() && e.kind == Kind::Toggle;
        let fg = if on { BGD } else { c };
        if on {
            rbox(fb, x, y, w, hgt, 18, c);
        } else {
            rbox(fb, x, y, w, hgt, 18, tint(c, 12));
            rbox_line(fb, x, y, w, hgt, 18, c, 2);
        }
        icons::draw(fb, Icon::of(e), x + 22, y + 18, fg);
        let state = match e.kind {
            Kind::Toggle => match (e.is_on(), e.pct()) {
                (true, Some(p)) => format!("{p}%"),
                (true, None) => "ON".into(),
                _ if e.unavailable() => "N/A".into(),
                _ => "OFF".into(),
            },
            Kind::Run => "RUN".into(),
            Kind::Press => "PRESS".into(),
            Kind::Number => format!("{}", e.value().unwrap_or(0)),
            Kind::ReadOnly => format!("{} {}", e.state, e.unit).trim().into(),
        };
        let sw = width(&F_PILL, &state);
        text_at(fb, &F_PILL, &state, x + w as i32 - 16, y + 24, fg, H::Right);
        let name = fit(&F_MID, &e.name, w as i32 - 60 - sw - 20);
        text_at(fb, &F_MID, &name, x + 42, y + 24, if on { BGD } else { TXT }, H::Left);
    }
    chip(fb, "SCROLL", DIMT, false);
}

/// TX screen: LP-700 power on the rim and in the middle, SWR bar, SPE row.
pub struct Tx<'a> {
    pub avg: f32,
    pub peak: f32,
    pub range: f32,
    pub swr: f32,
    pub band: &'a str,
    pub spe_oper: bool,
    pub spe_out: f32,
    pub spe_swr: f32,
    pub spe_temp: i32,
    pub alarm: Option<&'a str>,
}

fn swr_col(s: f32) -> Rgb565 {
    if s < 1.5 {
        GREEN
    } else if s < 2.0 {
        AMBER
    } else {
        RED
    }
}

pub fn tx<D: Target>(fb: &mut D, t: &Tx) {
    rim_ramp(fb, t.avg / t.range, Some((t.peak / t.range, TXT)));
    // Header: TX state in red.
    let lab = format!("TX  {}", t.band);
    let w = width(&F_PILL, &lab);
    let _ = Circle::with_center(Point::new(180 - w / 2 - 6, 30), 10).into_styled(PrimitiveStyle::with_fill(RED)).draw(fb);
    text_at(fb, &F_PILL, &lab, 180 - w / 2 + 4, 35, RED, H::Left);

    // Power, big.
    let p = format!("{}", t.avg.round() as i32);
    let pw = width(&F_BIG, &p);
    text_at(fb, &F_BIG, &p, 180 - pw / 2 - 12, 108, TXT, H::Left);
    text_at(fb, &F_PAGE, "W", 180 + pw / 2 - 8, 108, DIMT, H::Left);
    let sub = format!("LP-700   pk {} W   {}", t.peak.round() as i32, if t.range >= 1000.0 { "2K" } else { "200W" });
    text(fb, &F_SMALL, &sub, 180, 128, DIMT);

    // SWR bar 1.0 .. 3.0.
    let (x0, x1, y) = (70, 290, 146);
    let c = swr_col(t.swr);
    rbox(fb, x0, y, (x1 - x0) as u32, 12, 6, EDGE);
    let f = ((t.swr - 1.0) / 2.0).clamp(0.02, 1.0);
    rbox(fb, x0, y, ((x1 - x0) as f32 * f) as u32, 12, 6, c);
    for (v, l) in [(1.5f32, "1.5"), (2.0, "2"), (3.0, "3")] {
        let x = x0 + ((x1 - x0) as f32 * (v - 1.0) / 2.0) as i32;
        let _ = Rectangle::new(Point::new(x - 1, y - 3), Size::new(2, 18)).into_styled(PrimitiveStyle::with_fill(BGD)).draw(fb);
        text(fb, &F_TINY, l, x.min(x1 - 6), y + 26, DIMT);
    }
    text_at(fb, &F_SMALL, "1", x0, y + 26, DIMT, H::Left);
    text(fb, &F_MIDB, &format!("SWR {:.2}", t.swr), 180, y + 46, c);

    // SPE row.
    let sy = 206;
    if t.spe_oper {
        pill(fb, 50, sy, 80, 34, "OPER", GREEN, true);
        pill(fb, 136, sy, 92, 34, &format!("{} W", t.spe_out.round() as i32), AMBER, false);
        pill(fb, 234, sy, 76, 34, &format!("{} C", t.spe_temp), if t.spe_temp > 60 { RED } else { BLUE }, false);
    } else {
        pill(fb, 50, sy, 80, 34, "STBY", DIMT, false);
        text(fb, &F_SMALL, "SPE amp in standby", 222, sy + 22, DIMT);
    }
    text(fb, &F_TINY, "SPE 1.3K-FA", 180, sy + 46, DIMT);

    if let Some(a) = t.alarm {
        chip(fb, a, RED, true);
    } else {
        chip(fb, "TRANSMIT", RED, false);
    }
    let _ = (F_MID, BG);
}

/// Filled full-screen background (the composer draws over it).
pub fn clear<D: Target>(fb: &mut D) {
    let _ = Rectangle::new(Point::zero(), Size::new(360, 360)).into_styled(PrimitiveStyle::with_fill(BGD)).draw(fb);
}
