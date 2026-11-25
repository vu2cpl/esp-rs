//! Colours, fonts and text helpers shared by every screen.

use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle, RoundedRectangle},
};
use heapless::String;
use u8g2_fonts::{
    FontRenderer, fonts,
    types::{FontColor, HorizontalAlignment, VerticalPosition},
};

// Design B: deep navy, teal accent.
pub const BG: Rgb565 = Rgb565::new(0, 2, 2); // #070b12
pub const FG: Rgb565 = Rgb565::WHITE;
/// Unselected list text: softer than white.
pub const TEXT2: Rgb565 = Rgb565::new(24, 50, 27); // #c3cbd9
pub const MUTED: Rgb565 = Rgb565::new(15, 36, 22); // #7f93b0
pub const DIM: Rgb565 = Rgb565::new(11, 27, 16); // #5a6c86
pub const FAINT: Rgb565 = Rgb565::new(5, 14, 10);
pub const ACCENT: Rgb565 = Rgb565::new(5, 52, 22); // #2fd3b4 teal
pub const ACCENT_BG: Rgb565 = Rgb565::new(2, 14, 6); // #123a35
pub const ACCENT_ON: Rgb565 = Rgb565::new(0, 12, 5); // #06302a
pub const BLUE: Rgb565 = Rgb565::new(15, 49, 31); // #7cc4ff
pub const BLUE_BG: Rgb565 = Rgb565::new(3, 10, 6); // #1d2a36
pub const BTN: Rgb565 = Rgb565::new(2, 6, 5); // #111a28
pub const BTN_TXT: Rgb565 = Rgb565::new(17, 40, 23); // #8fa2bf
pub const TRACK: Rgb565 = Rgb565::new(2, 9, 7); // #16243a
pub const CARD: Rgb565 = Rgb565::new(2, 7, 6); // #121c30
pub const WARN: Rgb565 = Rgb565::new(31, 44, 0); // amber
pub const WARN_BG: Rgb565 = Rgb565::new(8, 12, 0); // #422f00
pub const AMBER: Rgb565 = Rgb565::new(31, 42, 5); // lamp light
pub const BAD: Rgb565 = Rgb565::new(31, 12, 8);
pub const BAD_BG: Rgb565 = Rgb565::new(9, 4, 2);
pub const GOOD: Rgb565 = Rgb565::new(8, 50, 10); // #43c851

pub const F_TINY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR08_tr>();
pub const F_SMALL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR10_tr>();
pub const F_PILL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB12_tr>();
pub const F_MID: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR14_tr>();
pub const F_MIDB: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB14_tr>();
pub const F_SCALE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR12_tr>();
pub const F_BIG: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso42_tn>();
pub const F_SUB: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tn>();
pub const F_PAGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB18_tr>();
pub const F_HUGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB24_tr>();

pub trait Target: DrawTarget<Color = Rgb565> {}
impl<T: DrawTarget<Color = Rgb565>> Target for T {}

pub fn text<D: Target>(fb: &mut D, font: &FontRenderer, s: &str, x: i32, y: i32, c: Rgb565) {
    text_at(fb, font, s, x, y, c, HorizontalAlignment::Center);
}

pub fn text_at<D: Target>(fb: &mut D, font: &FontRenderer, s: &str, x: i32, y: i32, c: Rgb565, align: HorizontalAlignment) {
    let _ = font.render_aligned(s, Point::new(x, y), VerticalPosition::Baseline, align, FontColor::Transparent(c), fb);
}

pub fn width(font: &FontRenderer, s: &str) -> i32 {
    font.get_rendered_dimensions(s, Point::zero(), VerticalPosition::Baseline)
        .ok()
        .and_then(|d| d.bounding_box)
        .map(|b| b.size.width as i32)
        .unwrap_or(0)
}

/// `s` cut down (with "..") until it is at most `max` px wide.
pub fn fit(font: &FontRenderer, s: &str, max: i32) -> String<52> {
    let mut out: String<52> = String::new();
    let _ = out.push_str(&s[..s.len().min(48)]);
    if width(font, &out) <= max {
        return out;
    }
    while !out.is_empty() {
        out.pop();
        let mut t: String<52> = out.clone();
        let _ = t.push_str("..");
        if width(font, &t) <= max {
            return t;
        }
    }
    out
}

/// A filled rounded box.
pub fn rbox<D: Target>(fb: &mut D, x: i32, y: i32, w: u32, h: u32, r: u32, fill: Rgb565) {
    let _ = RoundedRectangle::with_equal_corners(Rectangle::new(Point::new(x, y), Size::new(w, h)), Size::new(r, r))
        .into_styled(PrimitiveStyle::with_fill(fill))
        .draw(fb);
}

/// A rounded box outline.
pub fn rbox_line<D: Target>(fb: &mut D, x: i32, y: i32, w: u32, h: u32, r: u32, c: Rgb565, wid: u32) {
    let _ = RoundedRectangle::with_equal_corners(Rectangle::new(Point::new(x, y), Size::new(w, h)), Size::new(r, r))
        .into_styled(PrimitiveStyle::with_stroke(c, wid))
        .draw(fb);
}

/// Text centred on a pill.
pub fn pill<D: Target>(fb: &mut D, x: i32, y: i32, w: u32, s: &str, bg: Rgb565, fg: Rgb565) {
    rbox(fb, x, y, w, 26, 13, bg);
    text(fb, &F_PILL, s, x + w as i32 / 2, y + 18, fg);
}

/// Mix `a` towards `b` by `t` (0..=255).
pub fn mix(a: Rgb565, b: Rgb565, t: u32) -> Rgb565 {
    let f = |x: u8, y: u8| ((x as u32 * (255 - t) + y as u32 * t) / 255) as u8;
    Rgb565::new(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

const fn hex(v: u32) -> Rgb565 {
    Rgb565::new(((v >> 19) & 0x1f) as u8, ((v >> 10) & 0x3f) as u8, ((v >> 3) & 0x1f) as u8)
}

// "Pills" palette (UberSDR-dial style, chosen by Manoj 2026-11-25): colour
// says what a thing is; off = outline + faint tint, on = solid, dark text.
pub const P_DARK: Rgb565 = hex(0x05070d);
pub const P_EDGE: Rgb565 = hex(0x1c2740);
pub const P_PANEL: Rgb565 = hex(0x0d1322);
pub const P_TXT: Rgb565 = hex(0xe6ebf5);
pub const P_DIM: Rgb565 = hex(0x7a8599);
pub const P_CYAN: Rgb565 = hex(0x22d3ee);
pub const P_VIOLET: Rgb565 = hex(0xa78bfa);
pub const P_GREEN: Rgb565 = hex(0x34d399);
pub const P_AMBER: Rgb565 = hex(0xfbbf24);
pub const P_RED: Rgb565 = hex(0xf87171);
pub const P_BLUE: Rgb565 = hex(0x60a5fa);
/// Switches on the HA pages.
pub const P_INDIGO: Rgb565 = hex(0x818cf8);
/// Lights, BYPASS, the HA page: sky blue (Manoj picked it 2026-11-25 over
/// yellow, pink and orange, which looked dirty on the panel).
pub const P_SKY: Rgb565 = hex(0x38bdf8);

/// `c` faded into the background (pct 0..100).
pub fn tint(c: Rgb565, pct: u32) -> Rgb565 {
    mix(P_DARK, c, pct * 255 / 100)
}

/// A pill: solid `c` with dark text when `on`, else a faint tint of `c`
/// with a `c` outline and `c` text.
pub fn pill_box<D: Target>(fb: &mut D, x: i32, y: i32, w: u32, h: u32, c: Rgb565, on: bool) -> Rgb565 {
    let r = h / 2;
    if on {
        rbox(fb, x, y, w, h, r, c);
        P_DARK
    } else {
        // Off: plain dark fill, colour only in the outline (a tinted fill
        // looked dirty on the panel).
        rbox(fb, x, y, w, h, r, P_PANEL);
        rbox_line(fb, x, y, w, h, r, c, 2);
        c
    }
}
