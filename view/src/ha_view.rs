//! The HA pages: page switcher, entity list, light dimmer, rotator compass,
//! lightning screen and the yes/no prompt. Also the bottom bar every page
//! shares.
//!
//! "Pills" look (Manoj's pick, 2026-11-25, after madpsy's UberSDR dial):
//! coloured pill rows, solid = on, outline = off; the knob's row has a white
//! ring; an arc on the right rim shows where the list is scrolled.
//!
//! Layout on the 360 px round screen (shared parts never move):
//! - page header: name, arrows, dots  y 18..70 (all HA views; a tap here
//!   turns the page, left / right half)
//! - content              y 76..262
//! - page bar             y 268..300 (all pages)
//! - link line, battery   y 306..340

use core::fmt::Write as _;

use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Arc, Circle, Line, PrimitiveStyle, Rectangle, Triangle},
};
use heapless::{String, Vec};
use u8g2_fonts::types::HorizontalAlignment as H;

use crate::{
    icons::{self, Icon},
    model::{ENT_MAX, Entity, HaLink, HaState, Kind},
    theme::*,
};

/// Rows the list shows at once.
pub const ROWS: usize = 4;
pub const ROW_Y0: i32 = 78;
pub const ROW_H: i32 = 46;
const ROW_PILL: u32 = 40;
const ROW_X0: i32 = 40;
const ROW_W: u32 = 280;

/// The header band; taps above PILL_Y + PILL_H turn the page. Tall, with a
/// gap before the first row: touches near the top of the glass land a bit
/// low (Manoj hit the top row 9/10 when aiming at the right arrow).
pub const PILL_Y: i32 = 0;
pub const PILL_H: u32 = 70;

/// The HA screen's own state (what is selected, opened, asked).
#[derive(Clone, Debug, Default)]
pub struct HaUi {
    pub page: usize,
    /// Row on a list page; 0 = ANT, 1 = BYPASS on the lightning page.
    pub sel: usize,
    pub open: Option<Open>,
    pub prompt: Option<Prompt>,
}

/// An entity opened full screen: a light (the knob dims) or the rotator
/// compass (the knob sets the heading).
#[derive(Clone, Debug)]
pub struct Open {
    pub id: String<64>,
    /// Brightness percent, or the heading being set.
    pub value: i32,
    /// The knob moved the heading and GO has not been sent.
    pub dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Toggle / run / press the entity.
    Tap,
    /// Send the rotator to this heading.
    Go(i32),
    Stop,
}

#[derive(Clone, Debug)]
pub struct Prompt {
    /// Entity the answer acts on.
    pub id: String<64>,
    pub ask: Ask,
    /// What the question says, e.g. "Flex Radio" / "turn OFF?".
    pub title: String<48>,
    pub question: String<24>,
    /// YES is highlighted (NO is the default).
    pub yes: bool,
}

/// The entities a list page shows, as indexes into `h.entities`. A heading
/// sensor that a compass on the same page uses is not listed again.
pub fn rows(h: &HaState, p: usize) -> Vec<u8, ENT_MAX> {
    let mut out = Vec::new();
    let Some(pg) = h.pages.get(p) else { return out };
    let ents = h.page(p);
    let has_compass = ents.iter().any(|e| e.is_compass());
    for (i, e) in ents.iter().enumerate() {
        if has_compass && e.kind == Kind::ReadOnly && e.deg {
            continue;
        }
        let _ = out.push(pg.start + i as u8);
    }
    out
}

/// The heading sensor for a compass: a degree sensor on the same page,
/// preferring one with "heading" in its id.
pub fn heading_of<'a>(h: &'a HaState, page: usize) -> Option<&'a Entity> {
    let ents = h.page(page);
    ents.iter()
        .find(|e| e.kind == Kind::ReadOnly && e.deg && e.id.contains("heading"))
        .or_else(|| ents.iter().find(|e| e.kind == Kind::ReadOnly && e.deg))
}

/// The lightning page's parts, found by entity id.
pub struct Lightning<'a> {
    pub ant: Option<&'a Entity>,
    pub ant_act: Option<&'a Entity>,
    pub byp: Option<&'a Entity>,
    pub byp_act: Option<&'a Entity>,
    pub storm: Option<&'a Entity>,
    pub dist: Option<&'a Entity>,
    pub time: Option<&'a Entity>,
    pub threshold: Option<&'a Entity>,
    pub reconnect: Option<&'a Entity>,
    pub remaining: Option<&'a Entity>,
    pub hold: Option<&'a Entity>,
}

pub fn lightning(h: &HaState, page: usize) -> Lightning<'_> {
    let ents = h.page(page);
    let find = |f: &dyn Fn(&Entity) -> bool| ents.iter().find(|e| f(e));
    Lightning {
        ant: find(&|e| e.domain() == "switch"),
        ant_act: find(&|e| e.domain() == "script" && e.id.contains("ant")),
        byp: find(&|e| e.domain() == "binary_sensor" && e.id.ends_with("bypass")),
        byp_act: find(&|e| e.domain() == "script" && e.id.contains("byp")),
        storm: find(&|e| e.id.contains("storm")),
        dist: find(&|e| e.id.contains("distance")),
        time: find(&|e| e.id.contains("event_time")),
        threshold: find(&|e| e.id.contains("threshold")),
        reconnect: find(&|e| e.id.contains("reconnect")),
        remaining: find(&|e| e.id.contains("remaining")),
        hold: find(&|e| e.id.contains("hold")),
    }
}

/// The whole HA content area (everything above the page bar).
pub fn draw<D: Target>(fb: &mut D, h: &HaState, ui: &HaUi) {
    let page = ui.page.min(h.pages.len().saturating_sub(1));

    // Link trouble: say what is wrong and how to fix it.
    let trouble: Option<(&str, Rgb565, [&str; 2])> = match h.link {
        HaLink::Off => Some(("Home Assistant", MUTED, ["Set HA address", "and token on"])),
        HaLink::Connecting if h.pages.is_empty() => Some(("Connecting", P_SKY, ["Reaching", "Home Assistant"])),
        HaLink::BadToken => Some(("Token refused", BAD, ["Check the HA", "token on"])),
        HaLink::NotAdmin => Some(("Not admin", BAD, ["Use an HA admin", "user's token on"])),
        HaLink::Down if h.pages.is_empty() => Some(("HA not reachable", BAD, ["Can't reach", "Home Assistant"])),
        _ if h.pages.is_empty() => Some(("No pages", MUTED, ["No entities came", "back from HA"])),
        _ => None,
    };
    if let Some((title, col, lines)) = trouble {
        header(fb, title, None, col, false);
        text(fb, &F_MID, lines[0], 180, 140, FG);
        text(fb, &F_MID, lines[1], 180, 166, FG);
        let foot = if h.link == HaLink::Up { "see ha_pages.local.j2" } else { "the dial's web page" };
        text(fb, &F_SMALL, foot, 180, 198, DIM);
        return;
    }

    let stale = h.link == HaLink::Down;
    if let Some(o) = &ui.open {
        let name = h.find(&o.id).map(|e| e.name.as_str()).unwrap_or("back");
        header(fb, name, None, P_TXT, true);
        if let Some(e) = h.find(&o.id) {
            if e.is_compass() {
                draw_compass(fb, e, heading_of(h, page), o);
            } else {
                draw_light(fb, e, o);
            }
        }
    } else {
        let name = h.pages.get(page).map(|p| p.name.as_str()).unwrap_or("");
        header(fb, name, Some((page, h.pages.len())), if stale { P_DIM } else { P_TXT }, false);
        if h.is_lightning(page) {
            draw_lightning(fb, &lightning(h, page), ui.sel);
        } else {
            draw_list(fb, h, page, ui.sel);
        }
    }
    if let Some(p) = &ui.prompt {
        draw_prompt(fb, p);
    }
}

/// Page header: name big in capitals between two arrows, page dots under
/// it; inside an opened entity, a back arrow and the entity's name. Same
/// place on every HA view.
fn header<D: Target>(fb: &mut D, name: &str, pos: Option<(usize, usize)>, col: Rgb565, back: bool) {
    let cy = 40;
    if back {
        // Kept inside the light's brightness arc.
        chevron_big(fb, 106, cy + 6, -1, P_TXT);
        let n = fit(&F_PAGE, name, 120);
        text(fb, &F_PAGE, &n, 186, cy + 13, col);
        return;
    }
    chevron_big(fb, 90, cy + 16, -1, P_TXT);
    chevron_big(fb, 270, cy + 16, 1, P_TXT);
    let mut up: String<52> = String::new();
    for c in name.chars().take(48) {
        let _ = up.push(c.to_ascii_uppercase());
    }
    // One title size on every HA view (Manoj: same size, a bit bigger
    // than the old 12 pt, smaller than 24 pt).
    // Between the arrows, which sit well inside the glass's edge (at the
    // edge the bezel cut them off).
    let up = fit(&F_PAGE, &up, 156);
    text(fb, &F_PAGE, &up, 180, cy + 7, col);
    if let Some((cur, n)) = pos {
        let gap = 14;
        let x0 = 180 - gap * (n as i32 - 1) / 2;
        for i in 0..n {
            let (c, d) = if i == cur { (P_TXT, 8) } else { (P_EDGE, 6) };
            let _ = Circle::with_center(Point::new(x0 + i as i32 * gap, cy + 23), d).into_styled(PrimitiveStyle::with_fill(c)).draw(fb);
        }
    }
}

/// A big `<` or `>` for the header.
fn chevron_big<D: Target>(fb: &mut D, x: i32, y: i32, dir: i32, c: Rgb565) {
    // White, 5 px: grey 4 px arrows were barely seen on the panel.
    let s = PrimitiveStyle::with_stroke(c, 5);
    let _ = Line::new(Point::new(x - 6 * dir, y - 12), Point::new(x + 6 * dir, y)).into_styled(s).draw(fb);
    let _ = Line::new(Point::new(x + 6 * dir, y), Point::new(x - 6 * dir, y + 12)).into_styled(s).draw(fb);
}

/// Text with a drawn degree ring after it (the fonts have no '°'),
/// right-aligned at `x`. `cap` is the font's digit height.
fn deg_text<D: Target>(fb: &mut D, font: &u8g2_fonts::FontRenderer, s: &str, x: i32, y: i32, c: Rgb565, ring: i32, cap: i32) {
    let r = ring.max(2);
    text_at(fb, font, s, x - 2 * r - 2, y, c, H::Right);
    let top = y - cap;
    let _ = Circle::with_center(Point::new(x - r, top + r), (2 * r) as u32)
        .into_styled(PrimitiveStyle::with_stroke(c, if r > 3 { 2 } else { 1 }))
        .draw(fb);
}

fn draw_list<D: Target>(fb: &mut D, h: &HaState, page: usize, sel: usize) {
    let rows = rows(h, page);
    let n = rows.len();
    if n == 0 {
        text(fb, &F_MID, "...", 180, 156, DIM);
        return;
    }
    let sel = sel.min(n - 1);
    let first = if n <= ROWS { 0 } else { sel.saturating_sub(1).min(n - ROWS) };
    for (slot, &ix) in rows.iter().enumerate().skip(first).take(ROWS) {
        let e = &h.entities[ix as usize];
        let y = ROW_Y0 + (slot - first) as i32 * ROW_H;
        draw_row(fb, e, y, slot == sel);
    }
    // Scroll arc on the right rim: the track, and the part on screen.
    if n > ROWS {
        // Spans the rows' height (y 78..256 on the rim).
        const A0: f32 = -36.0;
        const SWEEP: f32 = 62.0;
        let tl = Point::new(6, 6);
        let _ = Arc::new(tl, 348, A0.deg(), SWEEP.deg()).into_styled(PrimitiveStyle::with_stroke(P_EDGE, 6)).draw(fb);
        let a = A0 + SWEEP * first as f32 / n as f32;
        let sw = SWEEP * ROWS as f32 / n as f32;
        let _ = Arc::new(tl, 348, a.deg(), sw.deg()).into_styled(PrimitiveStyle::with_stroke(P_DIM, 6)).draw(fb);
    }
}

/// Each entity's colour by what it is.
fn colour(e: &Entity) -> Rgb565 {
    if e.unavailable() && e.kind != Kind::Run && e.kind != Kind::Press {
        return P_DIM;
    }
    match (Icon::of(e), e.kind) {
        (Icon::Bulb, _) => P_SKY,
        (Icon::Scene | Icon::Play, _) | (_, Kind::Run | Kind::Press) => P_VIOLET,
        (Icon::Compass, _) => P_CYAN,
        // Switches (Shack and Home): indigo, Manoj's pick 2026-11-25.
        (_, Kind::Toggle) => P_INDIGO,
        _ => P_BLUE,
    }
}

fn draw_row<D: Target>(fb: &mut D, e: &Entity, y: i32, sel: bool) {
    let (x, w, hh) = (ROW_X0, ROW_W, ROW_PILL);
    let cy = y + hh as i32 / 2;
    let c = colour(e);
    let on = e.is_on() && (e.kind == Kind::Toggle || e.domain() == "binary_sensor");
    let fg = pill_box(fb, x, y, w, hh, c, on);
    if sel {
        rbox_line(fb, x - 4, y - 4, w + 8, hh + 8, (hh + 8) / 2, P_TXT, 2);
    }
    icons::draw(fb, Icon::of(e), x + 24, cy, fg);
    // Text is white (values) or grey (OFF, units) unless the pill is solid:
    // coloured text looked dirty on the panel (Manoj, 2026-11-25).
    let (fg, quiet) = if on { (P_DARK, P_DARK) } else { (P_TXT, P_DIM) };

    let right = x + w as i32 - 18;
    let base = cy + 6;
    let mut v: String<24> = String::new();
    let used = if e.unavailable() && e.kind != Kind::Run && e.kind != Kind::Press {
        text_at(fb, &F_PILL, "N/A", right, base, quiet, H::Right);
        width(&F_PILL, "N/A")
    } else {
        match e.kind {
            Kind::Toggle => {
                match (on, e.pct()) {
                    (true, Some(p)) => drop(write!(v, "{p}%")),
                    (true, None) => drop(v.push_str("ON")),
                    (false, _) => drop(v.push_str("OFF")),
                }
                text_at(fb, &F_PILL, &v, right, base, if on { fg } else { quiet }, H::Right);
                width(&F_PILL, &v)
            }
            Kind::Run | Kind::Press => {
                let s = if e.kind == Kind::Run { "RUN" } else { "PRESS" };
                text_at(fb, &F_PILL, s, right, base, fg, H::Right);
                width(&F_PILL, s)
            }
            Kind::Number => {
                let _ = write!(v, "{}", e.value().unwrap_or(0));
                if e.deg {
                    deg_text(fb, &F_MIDB, &v, right, base, fg, 3, 14);
                    width(&F_MIDB, &v) + 8
                } else {
                    text_at(fb, &F_MIDB, &v, right, base, fg, H::Right);
                    width(&F_MIDB, &v)
                }
            }
            Kind::ReadOnly => {
                if e.domain() == "binary_sensor" {
                    let _ = v.push_str(if on { "ON" } else { "OFF" });
                } else {
                    let _ = v.push_str(&e.state);
                }
                let mut wu = 0;
                if !e.unit.is_empty() && !e.deg {
                    text_at(fb, &F_SMALL, &e.unit, right, base, quiet, H::Right);
                    wu = width(&F_SMALL, &e.unit) + 5;
                }
                let v = fit(&F_MIDB, &v, 100);
                if e.deg {
                    deg_text(fb, &F_MIDB, &v, right, base, fg, 3, 14);
                    wu += 8;
                } else {
                    text_at(fb, &F_MIDB, &v, right - wu, base, fg, H::Right);
                }
                wu + width(&F_MIDB, &v)
            }
        }
    };
    let nx = x + 46;
    let name = fit(&F_MID, &e.name, right - used - 12 - nx);
    text_at(fb, &F_MID, &name, nx, base, if on { P_DARK } else { P_TXT }, H::Left);
}

/// Opened dimmable light: brightness arc round the rim, percent big.
fn draw_light<D: Target>(fb: &mut D, e: &Entity, o: &Open) {
    let on = e.is_on() || o.value > 0;
    let pct = o.value.clamp(0, 100);
    const START: f32 = 150.0;
    const SWEEP: f32 = 240.0;
    let d = 334u32;
    let tl = Point::new(180 - d as i32 / 2, 180 - d as i32 / 2);
    let _ = Arc::new(tl, d, START.deg(), SWEEP.deg()).into_styled(PrimitiveStyle::with_stroke(TRACK, 12)).draw(fb);
    if pct > 0 {
        let sw = SWEEP * pct as f32 / 100.0;
        let _ = Arc::new(tl, d, START.deg(), sw.deg()).into_styled(PrimitiveStyle::with_stroke(P_SKY, 12)).draw(fb);
        let a = (START + sw).to_radians();
        let r = d as f32 / 2.0;
        let p = Point::new(180 + (r * libm::cosf(a)) as i32, 180 + (r * libm::sinf(a)) as i32);
        let _ = Circle::with_center(p, 22).into_styled(PrimitiveStyle::with_fill(FG)).draw(fb);
        let _ = Circle::with_center(p, 12).into_styled(PrimitiveStyle::with_fill(P_SKY)).draw(fb);
    }

    // Bulb glow behind the name.
    let _ = Circle::with_center(Point::new(180, 86), 30)
        .into_styled(PrimitiveStyle::with_fill(if on { P_PANEL } else { BTN }))
        .draw(fb);
    icons::draw(fb, Icon::Bulb, 180, 86, if on { P_SKY } else { DIM });

    if pct > 0 {
        let mut v: String<6> = String::new();
        let _ = write!(v, "{pct}");
        let w = width(&F_BIG, &v);
        text_at(fb, &F_BIG, &v, 180 - w / 2 - 8, 184, FG, H::Left);
        text_at(fb, &F_PAGE, "%", 180 + w / 2 - 4, 184, MUTED, H::Left);
    } else {
        text(fb, &F_HUGE, "OFF", 180, 180, DIM);
    }
    let (bg, fg, s) = if pct > 0 { (P_SKY, BG, "ON") } else { (BTN, BTN_TXT, "OFF") };
    rbox(fb, 130, 200, 100, 32, 16, bg);
    text(fb, &F_PILL, s, 180, 221, fg);
    text(fb, &F_TINY, "turn to dim, tap on / off", 180, 252, DIM);
}

/// Opened rotator: 16-point rose, heading needle, target, GO / STOP.
fn draw_compass<D: Target>(fb: &mut D, e: &Entity, heading: Option<&Entity>, o: &Open) {
    const CXC: i32 = 180;
    const CYC: i32 = 164;
    const R: f32 = 100.0;
    let at = |deg: f32, r: f32| -> Point {
        let a = (deg - 90.0).to_radians();
        Point::new(CXC + libm::roundf(r * libm::cosf(a)) as i32, CYC + libm::roundf(r * libm::sinf(a)) as i32)
    };
    let _ = Circle::with_center(Point::new(CXC, CYC), (2.0 * R) as u32 + 2)
        .into_styled(PrimitiveStyle::with_stroke(TRACK, 3))
        .draw(fb);
    for i in 0..16 {
        let deg = i as f32 * 22.5;
        let (len, w, c) = if i % 4 == 0 { (14.0, 3, MUTED) } else if i % 2 == 0 { (10.0, 2, DIM) } else { (6.0, 1, DIM) };
        let _ = Line::new(at(deg, R - len), at(deg, R)).into_styled(PrimitiveStyle::with_stroke(c, w)).draw(fb);
    }
    for (i, l) in ["N", "E", "S", "W"].iter().enumerate() {
        let p = at(i as f32 * 90.0, R - 26.0);
        text(fb, &F_PILL, l, p.x, p.y + 6, if i == 0 { ACCENT } else { TEXT2 });
    }
    for (i, l) in ["NE", "SE", "SW", "NW"].iter().enumerate() {
        let p = at(45.0 + i as f32 * 90.0, R - 24.0);
        text(fb, &F_TINY, l, p.x, p.y + 4, DIM);
    }

    let hd = heading.and_then(|h| h.valuef());
    let target = e.value().unwrap_or(0);
    let want = if o.dirty { o.value } else { target };
    // Target: amber line with a dot on the rim.
    let _ = Line::new(at(want as f32, 56.0), at(want as f32, R - 2.0)).into_styled(PrimitiveStyle::with_stroke(P_SKY, 3)).draw(fb);
    let _ = Circle::with_center(at(want as f32, R + 1.0), 12).into_styled(PrimitiveStyle::with_fill(P_SKY)).draw(fb);
    // Heading: teal wedge.
    if let Some(hd) = hd {
        let _ = Triangle::new(at(hd, R - 4.0), at(hd - 9.0, 58.0), at(hd + 9.0, 58.0))
            .into_styled(PrimitiveStyle::with_fill(ACCENT))
            .draw(fb);
    }

    // Centre: heading number and the one button.
    let _ = Circle::with_center(Point::new(CXC, CYC), 104).into_styled(PrimitiveStyle::with_fill(CARD)).draw(fb);
    let mut v: String<8> = String::new();
    match hd {
        Some(h) => drop(write!(v, "{}", libm::roundf(h) as i32 % 360)),
        None => drop(v.push_str("--")),
    }
    let w = width(&F_SUB, &v);
    deg_text(fb, &F_SUB, &v, CXC + w / 2 + 6, CYC - 2, FG, 4, 24);
    text(fb, &F_TINY, "heading", CXC, CYC - 32, DIM);
    let moving = hd.is_some_and(|h| {
        let d = (libm::roundf(h) as i32 - target).rem_euclid(360);
        d.min(360 - d) > 3
    });
    let mut b: String<12> = String::new();
    let (bg, fg) = if o.dirty {
        let _ = write!(b, "GO {}", want);
        (P_SKY, BG)
    } else if moving {
        let _ = b.push_str("STOP");
        (BAD, FG)
    } else {
        let _ = b.push_str("on target");
        (CARD, DIM)
    };
    let bw = (width(&F_PILL, &b) + 22).max(64) as u32;
    rbox(fb, CXC - bw as i32 / 2, CYC + 10, bw, 26, 13, bg);
    text(fb, &F_PILL, &b, CXC, CYC + 28, fg);
}

fn storm_col(s: &str) -> Rgb565 {
    match s {
        "cold" | "clear" => ACCENT,
        "warm" | "near" => P_SKY,
        "hot" | "storm" => BAD,
        _ => MUTED,
    }
}

/// Lightning page: storm state, last strike, and the ANT / BYPASS buttons.
fn draw_lightning<D: Target>(fb: &mut D, l: &Lightning, sel: usize) {
    // Storm and last strike only when those sensors are on the page;
    // otherwise the protection timers, a little bigger.
    if let Some(st) = l.storm {
        let storm = st.state.as_str();
        let col = storm_col(storm);
        let mut up: String<12> = String::new();
        for c in storm.chars() {
            let _ = up.push(c.to_ascii_uppercase());
        }
        icons::draw(fb, Icon::Bolt, 112, 100, col);
        text_at(fb, &F_TINY, "STORM", 132, 88, DIM, H::Left);
        text_at(fb, &F_HUGE, &up, 130, 114, col, H::Left);
    }
    let mut a: String<40> = String::new();
    if let Some(d) = l.dist {
        let dist = Some(d.state.as_str()).filter(|s| !s.is_empty() && *s != "-" && *s != "unknown");
        let _ = write!(a, "last strike {}", dist.unwrap_or("--"));
        if dist.is_some() {
            let _ = a.push_str(" km");
        }
        if let Some(t) = l.time.filter(|e| !e.unavailable()) {
            let _ = write!(a, "  at {}", t.state.as_str());
        }
    }
    let mut b: String<40> = String::new();
    if let Some(t) = l.threshold {
        let _ = write!(b, "cut at {} km", t.state.as_str());
    }
    if let Some(r) = l.reconnect {
        let _ = write!(b, "{}back after {} min", if b.is_empty() { "" } else { "   " }, r.state.as_str());
    }
    if l.storm.is_some() || !a.is_empty() {
        text(fb, &F_SMALL, &a, 180, 138, TEXT2);
        text(fb, &F_TINY, &b, 180, 155, DIM);
    } else {
        text(fb, &F_MID, &b, 180, 126, P_TXT);
        let hold = l.hold.is_some_and(|e| e.is_on());
        text(fb, &F_SMALL, if hold { "manual hold ON" } else { "manual hold off" }, 180, 150, if hold { P_TXT } else { P_DIM });
    }

    // Two big buttons.
    let ant_on = l.ant.is_some_and(|e| e.is_on());
    let byp_on = l.byp.is_some_and(|e| e.is_on());
    let mut rem: String<16> = String::new();
    if byp_on && let Some(r) = l.remaining {
        let _ = write!(rem, "{} min left", r.state.as_str());
    }
    let (ac, aon, ast) = match l.ant {
        None => (P_DIM, false, "--"),
        Some(e) if e.unavailable() => (P_DIM, false, "N/A"),
        _ if ant_on => (P_GREEN, true, "ON"),
        _ => (P_RED, false, "OFF"),
    };
    let bst = if byp_on { if rem.is_empty() { "ON" } else { rem.as_str() } } else { "OFF" };
    big_button(fb, 50, 168, "ANT", ast, ac, aon, sel == 0);
    big_button(fb, 186, 168, "BYPASS", bst, P_SKY, byp_on, sel == 1);
    if l.storm.is_some() && l.hold.is_some_and(|e| e.is_on()) {
        text(fb, &F_TINY, "manual hold", 180, 256, P_SKY);
    }
}

fn big_button<D: Target>(fb: &mut D, x: i32, y: i32, title: &str, state: &str, c: Rgb565, on: bool, sel: bool) {
    let (w, h) = (124u32, 70u32);
    let (fg, sub) = if on {
        rbox(fb, x, y, w, h, 22, c);
        (P_DARK, P_DARK)
    } else {
        rbox(fb, x, y, w, h, 22, P_PANEL);
        rbox_line(fb, x, y, w, h, 22, c, 2);
        (P_TXT, P_DIM)
    };
    if sel {
        rbox_line(fb, x - 5, y - 5, w + 10, h + 10, 27, P_TXT, 2);
    }
    let cx = x + w as i32 / 2;
    text(fb, &F_PAGE, title, cx, y + 34, fg);
    text(fb, &F_SMALL, &fit(&F_SMALL, state, w as i32 - 12), cx, y + 56, sub);
}

/// Yes / no card over the screen. NO is the default; it closes as NO.
fn draw_prompt<D: Target>(fb: &mut D, p: &Prompt) {
    let (x, y, w, h) = (36, 84, 288u32, 164u32);
    // Hide what is under it (rows would show above and below the card).
    let _ = Rectangle::new(Point::new(0, 74), Size::new(360, (BAR_Y - 4 - 74) as u32))
        .into_styled(PrimitiveStyle::with_fill(BG))
        .draw(fb);
    rbox(fb, x, y, w, h, 24, CARD);
    rbox_line(fb, x, y, w, h, 24, P_DIM, 2);
    text(fb, &F_MID, &fit(&F_MID, &p.title, w as i32 - 40), 180, y + 38, TEXT2);
    text(fb, &F_PAGE, &fit(&F_PAGE, &p.question, w as i32 - 40), 180, y + 70, FG);
    let by = y + 96;
    let (bw, bh) = (104u32, 44u32);
    let nx = 180 - 8 - bw as i32;
    let yx = 188;
    let (nbg, nfg) = if p.yes { (BTN, BTN_TXT) } else { (FG, BG) };
    // Whichever answer is picked shows white (no yellow).
    let (ybg, yfg) = if p.yes { (FG, BG) } else { (BTN, BTN_TXT) };
    rbox(fb, nx, by, bw, bh, 22, nbg);
    rbox(fb, yx, by, bw, bh, 22, ybg);
    text(fb, &F_PAGE, "NO", nx + bw as i32 / 2, by + 30, nfg);
    text(fb, &F_PAGE, "YES", yx + bw as i32 / 2, by + 30, yfg);
}

// ---- Bottom bar: the same on every page -----------------------------------

pub const BAR_Y: i32 = 268;
pub const BAR_H: u32 = 32;
pub const BTN_W: u32 = 46;
pub const BTN_X0: i32 = 37;
pub const BTN_PITCH: i32 = 48;
pub const PAGE_NAMES: [&str; 6] = ["TUNE", "VOL", "ZOOM", "BAND", "MODE", "HA"];
/// Each page's colour in the page bar.
pub const PAGE_COLOURS: [Rgb565; 6] = [P_CYAN, P_GREEN, P_INDIGO, P_VIOLET, P_BLUE, P_SKY];
/// The ZOOM pill (index in [`PAGE_NAMES`]): greyed where there is no
/// panadapter of the dial's own (Flex Controller).
pub const ZOOM_PILL: usize = 2;
/// The HA pill (last).
pub const HA_PILL: usize = 5;

/// Battery for the bottom line.
#[derive(Clone, Copy, Debug)]
pub struct Bat {
    pub percent: u8,
    pub charging: bool,
}

/// Page bar, link status (dot + label) and the battery / IP line.
/// The menu's cog at the right end of the link line (same place on every
/// Flex / HA page; a tap anywhere on the line opens the menu).
pub fn menu_cog<D: Target>(fb: &mut D) {
    let (cx, cy) = (COG_X, 316);
    let _ = Circle::with_center(Point::new(cx, cy), 30)
        .into_styled(PrimitiveStyle::with_stroke(P_EDGE, 2))
        .draw(fb);
    // A drawn cog: a ring with eight teeth.
    let s = PrimitiveStyle::with_stroke(MUTED, 3);
    for k in 0..8 {
        let a = k as f32 * core::f32::consts::PI / 4.0;
        let (sn, cs) = (libm::sinf(a), libm::cosf(a));
        let p = |r: f32| Point::new(cx + libm::roundf(cs * r) as i32, cy + libm::roundf(sn * r) as i32);
        let _ = Line::new(p(6.0), p(9.0)).into_styled(s).draw(fb);
    }
    let _ = Circle::with_center(Point::new(cx, cy), 13).into_styled(PrimitiveStyle::with_stroke(MUTED, 3)).draw(fb);
}
const COG_X: i32 = 262;

/// The colour of a Wi-Fi signal reading (dBm): green where the dial's
/// link holds, white while it still works, red where audio breaks up
/// (below about -80 dBm, measured 2026-11-26).
pub fn rssi_colour(dbm: i32) -> Rgb565 {
    if dbm >= -70 {
        P_GREEN
    } else if dbm >= -80 {
        P_TXT
    } else {
        P_RED
    }
}

/// Four bars for a Wi-Fi signal, 16 x 10 px with its foot at (`x`, `y`).
pub fn rssi_bars<D: Target>(fb: &mut D, x: i32, y: i32, dbm: i32) {
    let n = if dbm >= -65 { 4 } else if dbm >= -72 { 3 } else if dbm >= -80 { 2 } else { 1 };
    let c = rssi_colour(dbm);
    for i in 0..4 {
        let h = 3 + i * 2 + i / 3;
        let col = if i < n { c } else { P_EDGE };
        let _ = Rectangle::new(Point::new(x + i * 4, y - h), Size::new(3, h as u32)).into_styled(PrimitiveStyle::with_fill(col)).draw(fb);
    }
}

/// `rssi`: the Wi-Fi signal at the dial, dBm (None = not known / no Wi-Fi).
pub fn bottom<D: Target>(fb: &mut D, page: usize, dot: Rgb565, label: &str, bat: Option<Bat>, ip: &str, rssi: Option<i32>) {
    bottom_with(fb, page, true, true, dot, label, bat, ip, rssi)
}

/// [`bottom`], with the ZOOM pill greyed when `zoom_ok` is false and the HA
/// pill when `ha_ok` is false (the site build has no HA). They keep their
/// places: shared controls never move.
#[allow(clippy::too_many_arguments)]
pub fn bottom_with<D: Target>(fb: &mut D, page: usize, zoom_ok: bool, ha_ok: bool, dot: Rgb565, label: &str, bat: Option<Bat>, ip: &str, rssi: Option<i32>) {
    for (i, name) in PAGE_NAMES.iter().enumerate() {
        let x0 = BTN_X0 + i as i32 * BTN_PITCH;
        let c = PAGE_COLOURS[i];
        let fg = if (i == ZOOM_PILL && !zoom_ok) || (i == HA_PILL && !ha_ok) {
            rbox(fb, x0, BAR_Y, BTN_W, BAR_H, BAR_H / 2, P_PANEL);
            rbox_line(fb, x0, BAR_Y, BTN_W, BAR_H, BAR_H / 2, P_EDGE, 2);
            P_EDGE
        } else if i == page {
            rbox(fb, x0, BAR_Y, BTN_W, BAR_H, BAR_H / 2, c);
            P_DARK
        } else {
            rbox(fb, x0, BAR_Y, BTN_W, BAR_H, BAR_H / 2, P_PANEL);
            rbox_line(fb, x0, BAR_Y, BTN_W, BAR_H, BAR_H / 2, tint(c, 70), 2);
            P_TXT
        };
        text(fb, &F_SMALL, name, x0 + BTN_W as i32 / 2, BAR_Y + 21, fg);
    }

    let w = width(&F_SMALL, label).max(1);
    let x0 = 180 - (w + 12) / 2;
    let _ = Circle::with_center(Point::new(x0 + 4, 314), 8).into_styled(PrimitiveStyle::with_fill(dot)).draw(fb);
    text_at(fb, &F_SMALL, label, x0 + 12, 318, MUTED, H::Left);

    let mut line: String<32> = String::new();
    if let Some(b) = bat {
        let _ = write!(line, "{}%", b.percent);
    }
    // The address only while there is no signal reading: both do not fit
    // inside the round glass on this row (172 px). (So the dial's IP is not
    // on screen while Wi-Fi is up: the DHCP address, or the router.)
    if !ip.is_empty() && rssi.is_none() {
        let _ = write!(line, "{}{}", if line.is_empty() { "" } else { "   " }, ip);
    }
    // Battery, percent and address, then the Wi-Fi bars and dBm.
    let mut sig: String<12> = String::new();
    if let Some(r) = rssi {
        let _ = write!(sig, "{r} dBm");
    }
    let tw = width(&F_TINY, &line);
    let icon_w = if bat.is_some() { 24 } else { 0 };
    let sig_w = if rssi.is_some() { 10 + 20 + width(&F_TINY, &sig) } else { 0 };
    let x = 180 - (icon_w + tw + sig_w) / 2;
    if let Some(b) = bat {
        battery_icon(fb, x, 330, b);
    }
    text_at(fb, &F_TINY, &line, x + icon_w, 338, DIM, H::Left);
    if let Some(r) = rssi {
        let sx = x + icon_w + tw + 10;
        rssi_bars(fb, sx, 339, r);
        text_at(fb, &F_TINY, &sig, sx + 20, 338, rssi_colour(r), H::Left);
    }
}

/// Phone-style battery: outline, fill to the level, nub; red below 15 %, a
/// white bolt while charging. Top-left at (x, y), 20x10.
pub fn battery_icon<D: Target>(fb: &mut D, x: i32, y: i32, b: Bat) {
    let col = if b.charging {
        ACCENT
    } else if b.percent < 15 {
        BAD
    } else if b.percent < 30 {
        P_SKY
    } else {
        MUTED
    };
    let _ = Rectangle::new(Point::new(x, y), Size::new(18, 10)).into_styled(PrimitiveStyle::with_stroke(col, 1)).draw(fb);
    let _ = Rectangle::new(Point::new(x + 18, y + 3), Size::new(2, 4)).into_styled(PrimitiveStyle::with_fill(col)).draw(fb);
    let fill = (14 * b.percent as u32).div_ceil(100);
    if fill > 0 {
        let _ = Rectangle::new(Point::new(x + 2, y + 2), Size::new(fill, 6)).into_styled(PrimitiveStyle::with_fill(col)).draw(fb);
    }
    if b.charging {
        let _ = Triangle::new(Point::new(x + 10, y + 1), Point::new(x + 6, y + 6), Point::new(x + 9, y + 6))
            .into_styled(PrimitiveStyle::with_fill(FG))
            .draw(fb);
        let _ = Triangle::new(Point::new(x + 8, y + 9), Point::new(x + 12, y + 4), Point::new(x + 9, y + 4))
            .into_styled(PrimitiveStyle::with_fill(FG))
            .draw(fb);
    }
}
