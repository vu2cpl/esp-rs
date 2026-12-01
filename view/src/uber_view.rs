//! The UberSDR screen: madpsy's UberSDR Dial Controller screen (v1.10.4,
//! `src/ui/screen_controller.cpp`), redrawn whole each frame. Layout,
//! colours, fonts and rules follow his code (see HANDOVER for the spec);
//! shown full-screen while the UberSDR page drives the dial.

use core::fmt::Write as _;

use heapless::String;

use crate::lvfont::{LvFont, M12, M14, M16, M40, Surface, blend, hex565, over, rgb565};

// ---- palette (his theme.h) ------------------------------------------------
pub const BG: u32 = 0x05070d;
pub const PANEL: u32 = 0x0d1322;
pub const EDGE: u32 = 0x1c2740;
pub const TEXT: u32 = 0xe6ebf5;
pub const DIM: u32 = 0x7a8599;
pub const ACCENT: u32 = 0x22d3ee;
pub const ACCENT2: u32 = 0xa78bfa;
pub const OK: u32 = 0x34d399;
pub const WARN: u32 = 0xfbbf24;
pub const BAD: u32 = 0xf87171;

/// Knob pages, in his enum order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Tune,
    Vol,
    Zoom,
    Sql,
    Bw,
    Step,
}

impl Page {
    pub fn colour(self) -> u32 {
        match self {
            Page::Tune => ACCENT,
            Page::Vol => OK,
            Page::Zoom => ACCENT2,
            Page::Sql => WARN,
            Page::Bw => 0xf472b6,
            Page::Step => 0x60a5fa,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Page::Tune => "TUNE",
            Page::Vol => "VOL",
            Page::Zoom => "ZOOM",
            Page::Sql => "SQL",
            Page::Bw => "BW",
            Page::Step => "STEP",
        }
    }
    /// Input code for a knob turn on this page.
    pub fn code(self) -> u8 {
        match self {
            Page::Tune => 1,
            Page::Vol => 2,
            Page::Zoom => 3,
            Page::Sql => 4,
            Page::Bw => 5,
            Page::Step => 6,
        }
    }
    /// The pill row, left to right.
    pub const ROW: [Page; 6] = [Page::Tune, Page::Zoom, Page::Sql, Page::Bw, Page::Step, Page::Vol];
    /// The chip's cycle.
    pub const CYCLE: [Page; 6] = [Page::Tune, Page::Vol, Page::Zoom, Page::Sql, Page::Bw, Page::Step];
}

/// What the page reports (his DialState).
#[derive(Clone, Debug, Default)]
pub struct UberState {
    pub connected: bool,
    pub valid: bool,
    pub usb: bool,
    /// Receiver mode: the dial is its own client over Wi-Fi (no page).
    pub wifi: bool,
    pub name: String<32>,
    pub freq: u32,
    /// Index into the page's modes, 255 = unknown.
    pub mode: u8,
    pub snr: Option<f32>,
    /// Signal level in dBFS, when the page sends it.
    pub dbfs: Option<f32>,
    pub audio_up: bool,
    pub sql_on: bool,
    pub sql_open: bool,
    pub muted: bool,
    pub locked: bool,
    pub volume: u8,
    pub sql_db: Option<f32>,
    pub bw_lo: i32,
    pub bw_hi: i32,
    pub step: u32,
    pub min_hz: u32,
    pub max_hz: u32,
}

/// The dial's own side of the screen.
#[derive(Clone, Debug, Default)]
pub struct UberUi {
    pub page: Page,
    /// Digit tuning: the place lit (0 = 1 Hz).
    pub digit: Option<u8>,
    /// Smoothed SNR for the rim.
    pub meter: f32,
    /// Knob acceleration shown in the info line (1 = none).
    pub accel: u32,
    pub battery: Option<(u8, bool)>,
    /// The Wi-Fi signal at the dial, dBm (None = not known).
    pub rssi: Option<i32>,
    /// The big readout in the middle (his Centre readout): 0 off, 1 SNR,
    /// 2 dBFS, 3 S-meter.
    pub readout: u8,
}

const MODES: [&str; 9] = ["LSB", "USB", "AM", "SAM", "NFM", "FM", "CW-L", "CW-U", "IQ"];

// ---- background: spectrum, scale, waterfall -------------------------------
pub const W: usize = 360;
pub const SPEC_H: usize = 150;
const SCALE_Y0: usize = SPEC_H + 2;
const SCALE_H: usize = 20;
pub const WF_Y0: usize = SCALE_Y0 + SCALE_H;
pub const WF_ROWS: usize = W - WF_Y0;
/// Room for the rim table (about 12 800 pixels, two words each).
pub const RIM_WORDS: usize = 2 * 14_000;

/// Rows of picture memory: the spectrum, the scale and the waterfall of
/// the "Both" layout, re-divided by the other layouts.
pub const PIC_ROWS: usize = SPEC_H + SCALE_H + WF_ROWS;

/// What fills the screen behind the controls (his Background setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bg {
    Off,
    Waterfall,
    Spectrum,
    #[default]
    Both,
}

impl Bg {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Bg::Off,
            1 => Bg::Waterfall,
            2 => Bg::Spectrum,
            _ => Bg::Both,
        }
    }
}

/// The spectrum and waterfall picture, fed one 160-point line at a time.
/// The buffer is the caller's (PSRAM on the dial), [`PIC_ROWS`] x [`W`].
pub struct Waterfall<'a> {
    /// Spectrum rows, then scale rows, then waterfall rows, as the layout
    /// divides them.
    pics: &'a mut [u16],
    bg: Bg,
    /// Spectrum rows and the screen row they start at.
    spec_h: usize,
    spec_y0: usize,
    /// Waterfall rows and the screen row they start at.
    wf_rows: usize,
    wf_y0: usize,
    /// The scale strip between them ("Both" only).
    scale_on: bool,
    /// The rim's pixels, worked out once: pairs of (x << 16 | y,
    /// frac << 16 | coverage << 8 | band). [`RIM_WORDS`] long.
    pub rim: &'a mut [u32],
    rim_n: usize,
    pub head: usize,
    pub floor: f32,
    pub center: u32,
    pub span: u32,
    acc: f64,
    scale_for: (u32, u32, i32),
    /// Half the width the centre readout needs: no scale labels there.
    gap: i32,
    pal: [u16; 256],
}

impl<'a> Waterfall<'a> {
    pub fn new(pics: &'a mut [u16], rim: &'a mut [u32]) -> Self {
        let rim_n = rim_table(rim);
        let pal = palette().map(u16::swap_bytes);
        let mut w = Self {
            pics,
            bg: Bg::Both,
            spec_h: 0,
            spec_y0: 0,
            wf_rows: 0,
            wf_y0: 0,
            scale_on: false,
            rim,
            rim_n,
            head: 0,
            floor: -999.0,
            center: 0,
            span: 0,
            acc: 0.0,
            scale_for: (0, 0, 0),
            gap: 0,
            pal,
        };
        w.set_bg(Bg::Both);
        w
    }

    pub fn bg(&self) -> Bg {
        self.bg
    }

    /// Change the layout; the picture starts again empty.
    pub fn set_bg(&mut self, bg: Bg) {
        self.bg = bg;
        // The two rows the full-screen layouts leave at the top are outside
        // the round glass anyway.
        (self.spec_h, self.spec_y0, self.wf_rows, self.wf_y0, self.scale_on) = match bg {
            Bg::Off => (0, 0, 0, 0, false),
            Bg::Waterfall => (0, 0, PIC_ROWS, W - PIC_ROWS, false),
            Bg::Spectrum => (PIC_ROWS, W - PIC_ROWS, 0, 0, false),
            Bg::Both => (SPEC_H, 0, WF_ROWS, WF_Y0, true),
        };
        // The three pictures are kept big-endian, as the frame is, so a
        // screen is copied out of them word for word.
        let sh = self.spec_h * W;
        self.pics[..sh].fill(rgb565(3, 5, 10).swap_bytes());
        self.pics[sh..].fill(0);
        if self.scale_on {
            self.pics[sh..sh + SCALE_H * W].fill(rgb565(6, 9, 16).swap_bytes());
        }
        self.head = 0;
        self.scale_for = (0, 0, 0);
    }

    /// Leave the scale's labels clear of the centre readout `mode` (his
    /// meter_gap_half: the widest figure the mode shows, plus 4 px).
    pub fn set_readout(&mut self, mode: u8) {
        let widest = match mode {
            1 => "-88",
            2 => "-188",
            3 => "S9+88",
            _ => "",
        };
        self.gap = if widest.is_empty() { 0 } else { M40.width(widest) / 2 + 4 };
    }

    fn scale_at(&self) -> usize {
        self.spec_h * W
    }

    fn ring_at(&self) -> usize {
        (self.spec_h + if self.scale_on { SCALE_H } else { 0 }) * W
    }

    /// One spectrum line: dB per point (<= -200 = nothing), centre and span.
    pub fn line(&mut self, pts: &[f32], center: u32, span: u32) {
        let n = pts.len();
        if n == 0 {
            return;
        }
        // History follows a retune at the same span.
        if span == self.span && center != self.center && span != 0 {
            self.acc += (self.center as f64 - center as f64) * W as f64 / span as f64;
            let dx = self.acc as i32;
            self.acc -= dx as f64;
            self.shift(dx);
        } else if span != self.span {
            self.acc = 0.0;
        }
        self.center = center;
        self.span = span;

        // Noise floor: 20th percentile, slow follow.
        let mut hist = [0u16; 256];
        let mut valid = 0u32;
        for &p in pts {
            if p > -200.0 {
                let b = ((p + 160.0) * 2.0 + 0.5).clamp(0.0, 255.0) as usize;
                hist[b] += 1;
                valid += 1;
            }
        }
        if valid > 0 {
            let mut cum = 0u32;
            let mut pc = 0;
            for (i, h) in hist.iter().enumerate() {
                cum += *h as u32;
                if cum * 5 >= valid {
                    pc = i;
                    break;
                }
            }
            let now = pc as f32 / 2.0 - 160.0;
            self.floor = if self.floor < -998.0 || libm::fabsf(now - self.floor) > 20.0 { now } else { 0.9 * self.floor + 0.1 * now };
        }

        // Resample to 360 px.
        let mut px = [0f32; W];
        for (x, v) in px.iter_mut().enumerate() {
            let pos = (x as f32 + 0.5) * n as f32 / W as f32 - 0.5;
            let i0 = if pos < 0.0 { -1 } else { pos as i32 };
            let f = pos - i0 as f32;
            let a = i0.clamp(0, n as i32 - 1) as usize;
            let b = (i0 + 1).clamp(0, n as i32 - 1) as usize;
            *v = if pts[a] <= -200.0 || pts[b] <= -200.0 { -200.0 } else { pts[a] * (1.0 - f) + pts[b] * f };
        }

        // Waterfall: newest row on top.
        if self.wf_rows > 0 {
            self.head = (self.head + self.wf_rows - 1) % self.wf_rows;
            let at = self.ring_at() + self.head * W;
            let floor = self.floor;
            let pal = self.pal;
            let row = &mut self.pics[at..at + W];
            for (x, &db) in px.iter().enumerate() {
                let v = (((db - (floor - 3.0)) / 45.0 * 255.0) as i32).clamp(0, 255);
                row[x] = pal[if db <= -200.0 { 0 } else { v as usize }];
            }
        }
        if self.spec_h == 0 {
            return;
        }

        // Spectrum trace with a gradient fill under it.
        let h = self.spec_h as i32;
        let lo = self.floor - 6.0;
        let line_c = rgb565(90, 112, 120).swap_bytes();
        // Trace height per column, and the span each column's line covers.
        let mut ya = [0i16; W];
        let mut yb = [0i16; W];
        let mut top = [0i16; W];
        let mut prev = -1i32;
        for (x, &db) in px.iter().enumerate() {
            let hh = (((db - lo) / 60.0 * h as f32) as i32).clamp(1, h);
            let y = h - hh;
            top[x] = y as i16;
            let (a, b) = if prev < 0 { (y, y) } else { (prev.min(y), prev.max(y)) };
            ya[x] = a as i16;
            yb[x] = b as i16;
            prev = y;
        }
        // Row by row (PSRAM likes sequential writes); the fill colour per row.
        let bg = rgb565(3, 5, 10).swap_bytes();
        for yy in 0..h {
            let t = 1.0 - yy as f32 / h as f32;
            let g = rgb565((5.0 + 8.0 * t) as u8, (40.0 + 50.0 * t) as u8, (62.0 + 40.0 * t) as u8).swap_bytes();
            let y16 = yy as i16;
            let mut out = [bg; W];
            for x in 0..W {
                if y16 >= ya[x] && y16 <= yb[x] {
                    out[x] = line_c;
                } else if y16 > top[x] {
                    out[x] = g;
                }
            }
            self.pics[yy as usize * W..(yy as usize + 1) * W].copy_from_slice(&out);
        }
    }

    fn shift(&mut self, dx: i32) {
        let n = dx.unsigned_abs().min(W as u32 - 1) as usize;
        if n == 0 {
            return;
        }
        let shift_rows = |buf: &mut [u16], fill: u16| {
            for row in buf.chunks_mut(W) {
                if dx > 0 {
                    row.copy_within(0..W - n, n);
                    row[..n].fill(fill);
                } else {
                    row.copy_within(n..W, 0);
                    row[W - n..].fill(fill);
                }
            }
        };
        let (sh, ra, rn) = (self.spec_h * W, self.ring_at(), self.wf_rows * W);
        shift_rows(&mut self.pics[..sh], rgb565(3, 5, 10).swap_bytes());
        shift_rows(&mut self.pics[ra..ra + rn], 0);
    }

    /// x of a frequency on the current view.
    pub fn x_of(&self, hz: i64) -> i32 {
        if self.span == 0 {
            return -1;
        }
        ((hz - (self.center as i64 - self.span as i64 / 2)) * W as i64 / self.span as i64) as i32
    }

    /// The frequency under pixel column `x` (its middle), the inverse of
    /// [`Self::x_of`]; None before the first line.
    pub fn hz_of(&self, x: i32) -> Option<i64> {
        if self.span == 0 || self.center == 0 {
            return None;
        }
        let w = W as i64;
        Some(self.center as i64 + (x.clamp(0, W as i32 - 1) as i64 * 2 + 1 - w) * self.span as i64 / (2 * w))
    }

    /// The frequency scale strip (MHz labels and ticks), redrawn when the view moves.
    fn scale_update(&mut self) {
        if !self.scale_on || self.scale_for == (self.center, self.span, self.gap) || self.span == 0 {
            return;
        }
        self.scale_for = (self.center, self.span, self.gap);
        let at = self.scale_at();
        let mut strip = Strip { px: &mut self.pics[at..at + SCALE_H * W], w: W as i32, h: SCALE_H as i32 };
        strip.px.fill(rgb565(6, 9, 16).swap_bytes());
        let lo = self.center as i64 - self.span as i64 / 2;
        let hi = lo + self.span as i64;
        let mut s: String<16> = String::new();
        let _ = write!(s, "{:.3}", hi as f64 / 1e6);
        let need = M16.width(&s) + 14;
        let mut step = 1000i64;
        let mut mult = 1;
        loop {
            if step * W as i64 / self.span as i64 >= need as i64 {
                break;
            }
            let (m, base) = match mult {
                1 => (2, 1),
                2 => (5, 1),
                _ => (1, 10),
            };
            step = step / mult * m * base;
            mult = m;
        }
        let sub = if mult == 2 { step / 4 } else { step / 5 };
        let major = rgb565(90, 112, 120);
        let minor = rgb565(45, 58, 66);
        let mut f = (lo / sub) * sub;
        while f <= hi {
            if f >= 0 {
                let x = ((f - lo) * W as i64 / self.span as i64) as i32;
                if (0..W as i32).contains(&x) {
                    let is_major = f % step == 0;
                    for yy in 0..if is_major { 4 } else { 2 } {
                        strip.set(x, yy, if is_major { major } else { minor });
                    }
                    if is_major {
                        s.clear();
                        let _ = write!(s, "{:.3}", f as f64 / 1e6);
                        let w = M16.width(&s);
                        let x0 = x - w / 2;
                        let clear = self.gap == 0 || x0 + w < 180 - self.gap || x0 > 180 + self.gap;
                        if x0 >= 19 && x0 + w <= 339 && clear {
                            // Baseline at strip row 17.
                            M16.draw(&mut strip, &s, x0, 17 - (M16.line_height - M16.base_line), hex565(TEXT), 255);
                        }
                    }
                }
            }
            f += sub;
        }
    }
}

/// A big-endian picture strip (see [`Waterfall::new`]).
struct Strip<'b> {
    px: &'b mut [u16],
    w: i32,
    h: i32,
}

impl Surface for Strip<'_> {
    fn get(&self, x: i32, y: i32) -> u16 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { 0 } else { self.px[(y * self.w + x) as usize].swap_bytes() }
    }
    fn set(&mut self, x: i32, y: i32, c: u16) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.px[(y * self.w + x) as usize] = c.swap_bytes();
        }
    }
}

fn palette() -> [u16; 256] {
    const ST: [(f32, [f32; 3]); 6] = [
        (0.0, [2.0, 4.0, 10.0]),
        (0.25, [10.0, 30.0, 110.0]),
        (0.5, [20.0, 190.0, 230.0]),
        (0.7, [250.0, 220.0, 60.0]),
        (0.88, [240.0, 70.0, 40.0]),
        (1.0, [255.0, 255.0, 255.0]),
    ];
    let mut pal = [0u16; 256];
    for (i, p) in pal.iter_mut().enumerate() {
        let x = i as f32 / 255.0;
        let mut k = 0;
        while k < 4 && x > ST[k + 1].0 {
            k += 1;
        }
        let t = (x - ST[k].0) / (ST[k + 1].0 - ST[k].0);
        let c = |j: usize| (0.45 * (ST[k].1[j] + t * (ST[k + 1].1[j] - ST[k].1[j]))) as u8;
        *p = rgb565(c(0), c(1), c(2));
    }
    pal
}

// ---- shapes ---------------------------------------------------------------

/// Anti-aliased rounded box: fill `fill` at `fill_opa`, border `bw` px in
/// `border` (opaque), as an LVGL button draws it.
#[allow(clippy::too_many_arguments)]
pub fn rbox<S: Surface + ?Sized>(fb: &mut S, x: i32, y: i32, w: i32, h: i32, r: i32, fill: u32, fill_opa: u32, border: Option<u32>, bw: i32) {
    let (fc, bc) = (hex565(fill), border.map(hex565));
    // All in integers (float calls are slow on the chip): plain-fill and
    // outside tests in half-pixels on squares; only the anti-aliased edge
    // needs a square root.
    let bw2 = if bc.is_some() { 2 * bw } else { 0 };
    let (r2, cx2, cy2) = (2 * r, 2 * x + w, 2 * y + h);
    let lim_in = r2 - bw2 - 1;
    let lim_out = r2 + 1;
    // Fill weight for [`blend`] (t of 256).
    let t = fill_opa + (fill_opa >> 7);
    let (c0, c1) = fb.rows();
    for py in y.max(c0)..(y + h).min(c1) {
        let dy2 = (2 * py + 1 - cy2).abs() - (h - r2);
        for px in x..x + w {
            let dx2 = (2 * px + 1 - cx2).abs() - (w - r2);
            let (inside, outside) = if dx2 > 0 && dy2 > 0 {
                let q = dx2 * dx2 + dy2 * dy2;
                (lim_in >= 0 && q <= lim_in * lim_in, q >= lim_out * lim_out)
            } else {
                let m = dx2.max(dy2);
                (m <= lim_in, m >= lim_out)
            };
            if outside {
                continue;
            }
            if inside {
                if fill_opa >= 250 {
                    fb.set(px, py, fc);
                } else if fill_opa > 0 {
                    let bg = fb.get(px, py);
                    fb.set(px, py, blend(fc, bg, t));
                }
                continue;
            }
            // Edge: signed distance in 1/16 px (half-pixels x 8), coverage
            // in 16ths. Integer only (float calls are slow on the chip).
            let out = if dx2 > 0 && dy2 > 0 { isqrt((64 * (dx2 * dx2 + dy2 * dy2)) as u32) as i32 } else { 8 * dx2.max(dy2) } - 8 * r2;
            let cov = (8 - out).clamp(0, 16) as u32;
            if cov == 0 {
                continue;
            }
            let bg = fb.get(px, py);
            let mut c = over(fc, bg, fill_opa * cov / 16);
            if let Some(b) = bc {
                let inner = (8 - (out + 16 * bw)).clamp(0, 16) as u32;
                let bcov = cov.saturating_sub(inner);
                c = over(b, c, 255 * bcov / 16);
            }
            fb.set(px, py, c);
        }
    }
}

/// Integer square root (floor).
fn isqrt(n: u32) -> u32 {
    let mut x = 0u32;
    let mut bit = 1u32 << 30;
    let mut n = n;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if n >= x + bit {
            n -= x + bit;
            x = (x >> 1) + bit;
        } else {
            x >>= 1;
        }
        bit >>= 2;
    }
    x
}

fn label<S: Surface + ?Sized>(fb: &mut S, f: &LvFont, s: &str, cx: i32, y: i32, c: u32) {
    f.draw(fb, s, cx - f.width(s) / 2, y, hex565(c), 255);
}

/// A label centred in a box (LVGL: `bx + bw/2 - lw/2`, `by + bh/2 - lh/2`).
fn label_in<S: Surface + ?Sized>(fb: &mut S, f: &LvFont, s: &str, bx: i32, by: i32, bw: i32, bh: i32, c: u32) {
    f.draw(fb, s, bx + bw / 2 - f.width(s) / 2, by + bh / 2 - f.line_height / 2, hex565(c), 255);
}

fn fmt_hz(out: &mut String<24>, hz: u32) {
    let g = |out: &mut String<24>, v: f64, unit: &str| {
        // %g: up to 6 significant digits, no trailing zeros.
        let mut s: String<16> = String::new();
        let _ = write!(s, "{:.3}", v);
        let t = s.trim_end_matches('0').trim_end_matches('.');
        let _ = write!(out, "{t} {unit}");
    };
    if hz >= 1_000_000 {
        g(out, hz as f64 / 1e6, "MHz");
    } else if hz >= 1000 {
        g(out, hz as f64 / 1e3, "kHz");
    } else {
        let _ = write!(out, "{hz} Hz");
    }
}

// ---- the rim --------------------------------------------------------------

fn snr_rgb(snr: f32) -> u16 {
    let lerp = |a: [f32; 3], b: [f32; 3], t: f32| rgb565((a[0] + t * (b[0] - a[0])) as u8, (a[1] + t * (b[1] - a[1])) as u8, (a[2] + t * (b[2] - a[2])) as u8);
    const R: [f32; 3] = [239.0, 68.0, 68.0];
    const A: [f32; 3] = [251.0, 191.0, 36.0];
    const G: [f32; 3] = [34.0, 197.0, 94.0];
    const B: [f32; 3] = [74.0, 222.0, 128.0];
    if snr < 3.0 {
        lerp(R, R, 0.0)
    } else if snr < 8.0 {
        lerp(R, A, (snr - 3.0) / 5.0)
    } else if snr < 12.0 {
        lerp(A, A, 0.0)
    } else if snr < 16.0 {
        lerp(A, G, (snr - 12.0) / 4.0)
    } else {
        lerp(G, B, ((snr - 16.0) / 14.0).min(1.0))
    }
}

struct Rim {
    /// Fill limit, 0..1 of the arc.
    lim: f32,
    gradient: bool,
    fill: u16,
    /// Fill opacity over the track, of 256 (256 = full).
    ind: u32,
    notch: Option<(f32, f32, u16)>,
}

fn rim_for(st: &UberState, ui: &UberUi) -> Rim {
    let frac = |v: f32, lo: f32, hi: f32| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    let notch_at = |f: f32, c: u32| {
        let a = 135.0 + 270.0 * f;
        let (s, e) = (libm::floorf(a) - 2.0, libm::floorf(a) + 2.0);
        Some((((s - 135.0) / 270.0).max(0.0), ((e - 135.0).min(270.0)) / 270.0, hex565(c)))
    };
    let sql = st.sql_on && st.sql_db.is_some();
    match ui.page {
        Page::Tune => Rim {
            lim: frac(ui.meter.clamp(-5.0, 30.0) * 10.0, -50.0, 300.0),
            gradient: true,
            fill: 0,
            ind: if sql && !st.sql_open { 128 } else { 256 },
            notch: if sql { notch_at((st.sql_db.unwrap_or(0.0) + 5.0) / 35.0, if st.sql_open { 0xffffff } else { WARN }) } else { None },
        },
        Page::Sql => Rim {
            lim: frac(libm::roundf(ui.meter.clamp(-11.0, 46.0)), -11.0, 46.0),
            gradient: false,
            fill: hex565(if !st.sql_on || st.sql_open { OK } else { DIM }),
            ind: 256,
            notch: notch_at(((if sql { st.sql_db.unwrap_or(-11.0) } else { -11.0 }) + 11.0) / 57.0, WARN),
        },
        Page::Vol => Rim { lim: frac(if st.muted { 0.0 } else { st.volume as f32 }, 0.0, 100.0), gradient: false, fill: hex565(OK), ind: 256, notch: None },
        Page::Bw => Rim { lim: frac((st.bw_hi - st.bw_lo).unsigned_abs() as f32, 0.0, 12000.0), gradient: false, fill: hex565(0xf472b6), ind: 256, notch: None },
        Page::Step => Rim {
            lim: frac(if st.step == 0 { 0.0 } else { libm::roundf(libm::log10f(st.step as f32) * 10.0) }, 0.0, 50.0),
            gradient: false,
            fill: hex565(0x60a5fa),
            ind: 256,
            notch: None,
        },
        Page::Zoom => Rim { lim: 0.0, gradient: false, fill: hex565(ACCENT2), ind: 256, notch: None },
    }
}

/// List the rim's pixels once: position, place along the arc (0..65535),
/// edge coverage (0..255) and band (1 = the meter, 0 = the inner backing).
fn rim_table(t: &mut [u32]) -> usize {
    let mut n = 0;
    for y in 0..360i32 {
        let dy = y as f32 - 179.5;
        if libm::fabsf(dy) > 177.0 {
            continue;
        }
        for x in 0..360i32 {
            let dx = x as f32 - 179.5;
            let d = libm::sqrtf(dx * dx + dy * dy);
            if !(162.0..=177.0).contains(&d) {
                continue;
            }
            let mut ang = libm::atan2f(dy, dx).to_degrees();
            if ang < 0.0 {
                ang += 360.0;
            }
            let rel = { let r = ang - 135.0; if r < 0.0 { r + 360.0 } else { r } };
            if rel > 270.0 {
                continue;
            }
            let band1 = d >= 169.0;
            let inner = if band1 { 169.0 } else { 163.0 };
            let cov = (176.5 - d).clamp(0.0, 1.0).min((d - inner + 0.5).clamp(0.0, 1.0));
            if n + 2 > t.len() {
                return n / 2;
            }
            t[n] = ((x as u32) << 16) | y as u32;
            t[n + 1] = (((rel / 270.0 * 65535.0) as u32) << 16) | (((cov * 255.0) as u32) << 8) | band1 as u32;
            n += 2;
        }
    }
    n / 2
}

fn draw_rim<S: Surface + ?Sized>(fb: &mut S, rim: &Rim, table: &[u32]) {
    let (bgc, edge) = (hex565(BG), hex565(EDGE));
    // The gradient by place along the arc, worked out per call in 64 steps.
    let mut grad = [0u16; 65];
    if rim.gradient {
        for (i, g) in grad.iter_mut().enumerate() {
            *g = snr_rgb(-5.0 + i as f32 / 64.0 * 35.0);
        }
    }
    let lim = (rim.lim * 65535.0) as u32;
    let notch = rim.notch.map(|(a, b, c)| ((a * 65535.0) as u32, (b * 65535.0) as u32, c));
    let (c0, c1) = fb.rows();
    for e in table.chunks_exact(2) {
        let (x, y) = ((e[0] >> 16) as i32, (e[0] & 0xffff) as i32);
        if y < c0 || y >= c1 {
            continue;
        }
        let frac = e[1] >> 16;
        let cov = (e[1] >> 8) & 0xff;
        let band1 = e[1] & 1 != 0;
        let colour = match notch {
            Some((m0, m1, c)) if m0 <= m1 && frac >= m0 && frac <= m1 => c,
            _ if !band1 => bgc,
            _ if frac <= lim && lim > 0 => {
                let f = if rim.gradient { grad[(frac * 64 / 65535) as usize] } else { rim.fill };
                if rim.ind < 250 { blend(f, edge, rim.ind) } else { f }
            }
            _ => edge,
        };
        fb.set(x, y, if cov >= 255 { colour } else { blend(colour, bgc, cov + 1) });
    }
}

// ---- the whole screen -----------------------------------------------------

fn battery<S: Surface + ?Sized>(fb: &mut S, x: i32, y: i32, pct: u8, charging: bool) {
    rbox(fb, x, y, 22, 11, 2, DIM, 0, Some(DIM), 1);
    let col = if charging {
        ACCENT
    } else if pct < 15 {
        BAD
    } else if pct < 30 {
        WARN
    } else {
        OK
    };
    rbox(fb, x + 2, y + 2, (18 * pct as i32 / 100).max(2), 7, 1, col, 255, None, 0);
    rbox(fb, x + 22, y + 3, 2, 5, 0, DIM, 255, None, 0);
    if charging {
        M12.draw(fb, "\u{f0e7}", x + 7, y + 5 - M12.line_height / 2, hex565(TEXT), 255);
    }
}

fn header<S: Surface + ?Sized>(fb: &mut S, st: &UberState, ui: &UberUi) {
    let dot = if !st.connected {
        DIM
    } else if st.valid && st.audio_up {
        OK
    } else {
        WARN
    };
    let sym = if st.wifi { "\u{f1eb}" } else if st.usb { "\u{f287}" } else { "\u{f293}" };
    let mut t: String<48> = String::new();
    let _ = write!(t, "{sym} ");
    if !st.connected {
        let _ = t.push_str("waiting");
    } else if st.name.is_empty() {
        let _ = t.push_str("connected");
    } else {
        let _ = t.push_str(&st.name);
    }
    let tw = M14.width(&t);
    let total = 8 + 6 + tw + if ui.battery.is_some() { 6 + 25 } else { 0 };
    let mut x = 60 + (240 - total) / 2;
    rbox(fb, x, 28, 8, 8, 4, dot, 255, None, 0);
    x += 14;
    M14.draw(fb, &t, x, 24, hex565(DIM), 255);
    x += tw + 6;
    if let Some((p, c)) = ui.battery {
        battery(fb, x, 26, p, c);
    }
}

fn padlock<S: Surface + ?Sized>(fb: &mut S, x: i32, y: i32, locked: bool) {
    let (border, icon) = if locked { (WARN, WARN) } else { (EDGE, DIM) };
    if locked {
        rbox(fb, x, y, 40, 40, 20, WARN, 51, Some(border), 2);
    } else {
        rbox(fb, x, y, 40, 40, 20, PANEL, 255, Some(border), 2);
    }
    let (ox, oy, a0) = if locked { (0, -3, 180.0f32) } else { (2, -6, 200.0f32) };
    let (cx, cy) = (x as f32 + 20.0 + ox as f32, y as f32 + 20.0 + oy as f32);
    let ic = hex565(icon);
    for py in (cy as i32 - 7)..(cy as i32 + 7) {
        for px in (cx as i32 - 7)..(cx as i32 + 7) {
            let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            let d = libm::sqrtf(dx * dx + dy * dy);
            let mut a = libm::atan2f(dy, dx).to_degrees();
            if a < 0.0 {
                a += 360.0;
            }
            if a < a0 && a > 1.0 {
                continue;
            }
            let cov = (6.0 - d + 0.5).clamp(0.0, 1.0).min((d - 4.0 + 0.5).clamp(0.0, 1.0));
            if cov > 0.0 {
                let bg = fb.get(px, py);
                fb.set(px, py, over(ic, bg, (cov * 255.0) as u32));
            }
        }
    }
    rbox(fb, x + 12, y + 18, 16, 11, 2, icon, 255, None, 0);
}

/// Disconnected from the menu (Receiver mode and Flex TRX): the UberSDR
/// slot or the Flex slice is given back until the knob is turned.
pub fn released<S: Surface + ?Sized>(fb: &mut S, flex: bool) {
    for y in 0..360 {
        fb.put_row(y, &[hex565(BG); W]);
    }
    label(fb, &M40, "\u{f1eb}", 180, 96, DIM);
    label(fb, &M16, "Disconnected", 180, 152, TEXT);
    let what = if flex { "The Flex slice is free" } else { "The UberSDR slot is free" };
    label(fb, &M12, what, 180, 182, DIM);
    label(fb, &M12, "Turn the knob or touch", 180, 210, ACCENT);
    label(fb, &M12, "the screen to connect again", 180, 225, ACCENT);
}

/// Rows holding the frequency, the lit digit and the info line: what a
/// knob turn changes. [`draw`] into a [`crate::lvfont::Clip`] of these rows
/// redraws just them.
pub const FREQ_ROWS: (i32, i32) = (40, 116);

/// Draw the UberSDR screen. `wf` = the background picture, if any.
pub fn draw<S: Surface + ?Sized>(fb: &mut S, st: &UberState, ui: &UberUi, wf: Option<&mut Waterfall<'_>>) {
    background(fb, st, ui, wf);
    widgets(fb, st, ui);
}

/// Spectrum, scale, waterfall, passband, marker and the rim.
pub fn background<S: Surface + ?Sized>(fb: &mut S, st: &UberState, ui: &UberUi, wf: Option<&mut Waterfall<'_>>) {
    let live = st.connected && st.valid;
    match wf {
        Some(wf) => {
            picture(fb, wf, live, st.freq, st.bw_lo, st.bw_hi);
            rim(fb, st, ui, wf);
        }
        None => {
            for y in 0..360 {
                fb.put_row(y, &[0u16; W]);
            }
        }
    }
}

/// The background picture alone: spectrum, scale and waterfall rows with
/// the passband shaded and the tuned frequency marked. Flex TRX uses it too.
pub fn picture<S: Surface + ?Sized>(fb: &mut S, wf: &mut Waterfall<'_>, live: bool, freq: u32, bw_lo: i32, bw_hi: i32) {
    {
        {
            wf.scale_update();
            let div = rgb565(14, 20, 34).swap_bytes();
            let (pb, mk) = if live && wf.bg != Bg::Off && wf.span != 0 && freq != 0 {
                let mut x0 = wf.x_of(freq as i64 + bw_lo as i64);
                let mut x1 = wf.x_of(freq as i64 + bw_hi as i64);
                if x1 - x0 < 2 {
                    x1 = x0 + 2;
                }
                x0 = x0.clamp(0, 360);
                x1 = x1.clamp(0, 360);
                let m = wf.x_of(freq as i64);
                (Some((x0, x1)), (0..359).contains(&m).then_some(m))
            } else {
                (None, None)
            };
            let (acc, bad) = (hex565(ACCENT), hex565(BAD));
            let (c0, c1) = fb.rows();
            for y in c0.max(0) as usize..c1.min(W as i32) as usize {
                let row: &[u16] = if (wf.spec_y0..wf.spec_y0 + wf.spec_h).contains(&y) {
                    let r = y - wf.spec_y0;
                    &wf.pics[r * W..(r + 1) * W]
                } else if wf.scale_on && (SCALE_Y0..WF_Y0).contains(&y) {
                    let at = wf.scale_at() + (y - SCALE_Y0) * W;
                    &wf.pics[at..at + W]
                } else if wf.wf_rows > 0 && (wf.wf_y0..wf.wf_y0 + wf.wf_rows).contains(&y) {
                    let at = wf.ring_at() + (wf.head + y - wf.wf_y0) % wf.wf_rows * W;
                    &wf.pics[at..at + W]
                } else {
                    &[]
                };
                let mut out = [if wf.bg == Bg::Both { div } else { 0 }; W];
                if !row.is_empty() {
                    out.copy_from_slice(row);
                }
                if let Some((x0, x1)) = pb {
                    for c in &mut out[x0 as usize..x1 as usize] {
                        *c = blend(acc, c.swap_bytes(), 51).swap_bytes();
                    }
                }
                if let Some(m) = mk {
                    for c in &mut out[m as usize..m as usize + 2] {
                        *c = blend(bad, c.swap_bytes(), 102).swap_bytes();
                    }
                }
                fb.put_row_be(y as i32, &out);
            }
        }
    }
}

/// The rim meter alone.
fn rim<S: Surface + ?Sized>(fb: &mut S, st: &UberState, ui: &UberUi, wf: &Waterfall<'_>) {
    draw_rim(fb, &rim_for(st, ui), &wf.rim[..wf.rim_n * 2]);
}

/// The centre readout, as v2 shows it (lib/format.js, TopBar's meter): SNR
/// and dBFS in whole dB, the S-meter as S0..S9, S9+n (S9 = -73 dBFS, 6 dB
/// an S-unit below), coloured like v2's ramps. (value, caption, colour);
/// None when off.
pub fn readout(st: &UberState, mode: u8) -> Option<(String<16>, String<24>, u32)> {
    let (mut v, mut c) = (String::new(), String::new());
    let mut col = DIM;
    let su = s_units;
    let round = |x: f32| libm::floorf(x + 0.5) as i32;
    match (mode, st.snr, st.dbfs) {
        (0, ..) | (4.., ..) => return None,
        (1, snr, _) => {
            let _ = c.push_str("SNR dB");
            match snr {
                None => {
                    let _ = v.push_str("--");
                }
                Some(x) => {
                    let r = libm::roundf(x) as i32;
                    let _ = write!(v, "{r}");
                    col = if r >= 15 { OK } else if r >= 6 { WARN } else { BAD };
                }
            }
        }
        (m, _, None) => {
            let _ = v.push_str("--");
            let _ = c.push_str(if m == 3 { "S-meter" } else { "dBFS" });
        }
        (2, _, Some(d)) => {
            let _ = write!(v, "{}", libm::roundf(d) as i32);
            let _ = c.push_str("dBFS");
            col = s_colour(su(d));
        }
        (_, _, Some(d)) => {
            let s = su(d);
            if s < 1.0 {
                let _ = v.push_str("S0");
            } else if s <= 9.0 {
                let _ = write!(v, "S{}", round(s));
            } else {
                let _ = write!(v, "S9+{}", round(d + 73.0));
            }
            let _ = write!(c, "{} dBFS", libm::roundf(d) as i32);
            col = s_colour(s);
        }
    }
    Some((v, c, col))
}

/// dBFS to S-units (S9 = -73 dBFS, 6 dB a unit below, 10 dB above).
/// Kept out of line, and its constants opaque: the Xtensa LLVM backend
/// fails on a select between float constants ("Cannot select
/// XtensaISD::PCREL_WRAPPER", 2026-11-25).
#[inline(never)]
fn s_units(d: f32) -> f32 {
    let (six, ten) = (core::hint::black_box(6.0f32), core::hint::black_box(10.0f32));
    if d < -121.0 {
        return 0.0;
    }
    if d < -73.0 {
        return 1.0 + (d + 121.0) / six;
    }
    9.0 + (d + 73.0) / ten
}

/// v2's sUnitColour: hsl(hue, 90 %, 55 %), hue 0 (S1) .. 120 (S9 and up).
fn s_colour(su: f32) -> u32 {
    let c = su.clamp(1.0, 9.0);
    let h = (c - 1.0) / 8.0 * 120.0;
    let (sat, l) = (0.9f32, 0.55f32);
    let ch = (1.0 - libm::fabsf(2.0 * l - 1.0)) * sat;
    let hp = h / 60.0;
    let x = ch * (1.0 - libm::fabsf(libm::fmodf(hp, 2.0) - 1.0));
    let (r, g) = if hp < 1.0 { (ch, x) } else { (x, ch) };
    let m = l - ch / 2.0;
    let u = |v: f32| (libm::roundf(v.clamp(0.0, 1.0) * 255.0)) as u32;
    (u(r + m) << 16) | (u(g + m) << 8) | u(m)
}

/// Header, frequency, pills, buttons, chip and cog.
pub fn widgets<S: Surface + ?Sized>(fb: &mut S, st: &UberState, ui: &UberUi) {
    let live = st.connected && st.valid;
    header(fb, st, ui);

    if live {
        // Frequency.
        let mut f: String<16> = String::new();
        let _ = write!(f, "{}.{:03}.{:03}", st.freq / 1_000_000, st.freq / 1000 % 1000, st.freq % 1000);
        let fx = 180 - M40.width(&f) / 2;
        // Digit tuning: the lit digit gets a dark cyan box and a cyan glyph.
        let lit = ui.digit.and_then(|place| {
            let digits = f.chars().filter(|c| c.is_ascii_digit()).count();
            let mut seen = 0;
            f.char_indices().find_map(|(i, ch)| {
                if !ch.is_ascii_digit() {
                    return None;
                }
                seen += 1;
                (digits - seen == place as usize).then_some(i)
            })
        });
        if let Some(i) = lit {
            let x = fx + M40.width(&f[..i]);
            rbox(fb, x, 50, M40.width(&f[..i + 1]) - M40.width(&f[..i]), 44, 0, 0x0b3b44, 255, None, 0);
        }
        M40.draw(fb, &f, fx, 50, hex565(TEXT), 255);
        if let Some(i) = lit {
            M40.draw(fb, &f[i..i + 1], fx + M40.width(&f[..i]), 50, hex565(ACCENT), 255);
        }

        // Info line.
        let mut s: String<24> = String::new();
        fmt_hz(&mut s, st.step * ui.accel.max(1));
        let mut b: String<24> = String::new();
        fmt_hz(&mut b, (st.bw_hi - st.bw_lo).unsigned_abs());
        let mut info: String<64> = String::new();
        let _ = write!(info, "STEP {}{}   \u{2022}   BW {}{}", s, if ui.accel > 1 { " \u{f0e7}" } else { "" }, b, if st.locked { "    \u{f00d} LOCK" } else { "" });
        // The Wi-Fi signal ends the line, in its own colour: green to -70
        // dBm, white to -80, red below (audio breaks up there). The header
        // has no room for it inside the round glass.
        let mut sig: String<24> = String::new();
        if let Some(r) = ui.rssi {
            let _ = write!(sig, "   \u{2022}   {r} dBm");
        }
        let (w1, w2) = (M12.width(&info), if sig.is_empty() { 0 } else { M12.width(&sig) });
        let x0 = 180 - (w1 + w2) / 2;
        M12.draw(fb, &info, x0, 98, hex565(if ui.accel > 1 { ACCENT } else { DIM }), 255);
        if let Some(r) = ui.rssi {
            M12.draw(fb, &sig, x0 + w1, 98, hex565(if r >= -70 { OK } else if r >= -80 { TEXT } else { BAD }), 255);
        }

        // Centre readout (his LV_ALIGN_CENTER 0 / -36, -4, 14).
        if let Some((v, c, col)) = readout(st, ui.readout) {
            label(fb, &M40, &v, 180, 144 - M40.line_height / 2, col);
            label(fb, &M12, &c, 180, 176 - M12.line_height / 2, DIM);
            if st.sql_on && let Some(d) = st.sql_db {
                let mut q: String<40> = String::new();
                let _ = write!(q, "SQL {} dB  \u{2022}  {}", d as i32, if st.sql_open { "OPEN" } else { "closed" });
                label(fb, &M12, &q, 180, 194 - M12.line_height / 2, if st.sql_open { OK } else { DIM });
            }
        }

        // Page pills.
        for (i, p) in Page::ROW.iter().enumerate() {
            let x = 32 + i as i32 * 50;
            let sel = *p == ui.page;
            rbox(fb, x, 212, 46, 40, 20, p.colour(), if sel { 255 } else { 25 }, Some(p.colour()), 2);
            label_in(fb, &M12, p.name(), x, 212, 46, 40, if sel { BG } else { p.colour() });
        }

        // Mode, padlock, centre, volume.
        let m = MODES.get(st.mode as usize).copied().unwrap_or("--");
        rbox(fb, 43, 268, 70, 30, 15, EDGE, 51, Some(EDGE), 2);
        label_in(fb, &M16, m, 43, 268, 70, 30, TEXT);
        padlock(fb, 124, 263, st.locked);
        rbox(fb, 196, 263, 40, 40, 20, PANEL, 255, Some(ACCENT), 2);
        label_in(fb, &M16, "\u{f124}", 196, 263, 40, 40, ACCENT);
        let mut v: String<16> = String::new();
        let _ = write!(v, "{} {}", if st.muted { "\u{f026}" } else { "\u{f028}" }, st.volume);
        rbox(fb, 247, 268, 70, 30, 15, EDGE, 51, Some(EDGE), 2);
        label_in(fb, &M16, &v, 247, 268, 70, 30, if st.muted { BAD } else { TEXT });
    } else {
        // Waiting panel (USB wording).
        let ic = if st.usb { "\u{f287}" } else { "\u{f293}" };
        let y0 = if st.usb { 79 } else { 86 };
        label(fb, &M40, ic, 180, y0, ACCENT2);
        label(fb, &M16, "VU2CPL Knob Dial", 180, y0 + 52, TEXT);
        let lines: &[&str] = if st.usb {
            &["Plug into a computer, open", "UberSDR in Chrome or the", "desktop app, then SDR Control", "\u{f054}  Dial  \u{f054}  USB  \u{f054}  Connect"]
        } else {
            &["Open UberSDR in Chrome", "or the desktop app, then", "SDR Control  \u{f054}  Dial  \u{f054}  Connect"]
        };
        for (i, l) in lines.iter().enumerate() {
            label(fb, &M12, l, 180, y0 + 78 + i as i32 * 15, DIM);
        }
    }

    // Chip and cog (always).
    let c = ui.page.colour();
    let mut chip: String<24> = String::new();
    match ui.page {
        Page::Tune => {
            let _ = chip.push_str("\u{f074}  ");
            match ui.digit {
                Some(p) => {
                    let mut h: String<24> = String::new();
                    fmt_hz(&mut h, 10u32.pow(p as u32));
                    let _ = chip.push_str(&h);
                }
                None => {
                    let _ = chip.push_str("TUNE");
                }
            }
        }
        Page::Zoom => {
            let _ = chip.push_str("\u{f067}  ZOOM");
        }
        Page::Vol => {
            let _ = write!(chip, "\u{f028}  {}", if st.muted { 0 } else { st.volume });
        }
        Page::Sql => match st.sql_db {
            Some(d) if st.sql_on => {
                let _ = write!(chip, "SQL  {} dB", d as i32);
            }
            _ => {
                let _ = chip.push_str("SQL  off");
            }
        },
        Page::Bw => {
            let w = (st.bw_hi - st.bw_lo).unsigned_abs();
            if w >= 1000 {
                let _ = write!(chip, "BW  {}.{:02}k", w / 1000, w % 1000 / 10);
            } else {
                let _ = write!(chip, "BW  {w}");
            }
        }
        Page::Step => {
            let mut h: String<24> = String::new();
            fmt_hz(&mut h, st.step);
            let _ = write!(chip, "STEP  {h}");
        }
    }
    rbox(fb, 96, 304, 124, 38, 19, c, 51, Some(c), 2);
    label_in(fb, &M16, &chip, 96, 304, 124, 38, c);
    rbox(fb, 227, 304, 38, 38, 19, DIM, 51, Some(DIM), 2);
    label_in(fb, &M16, "\u{f013}", 227, 304, 38, 38, DIM);
}
