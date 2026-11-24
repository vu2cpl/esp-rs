//! Screen, knob behaviour and LED ring.
//!
//! Layout (360x360 round): status line, band, big frequency, mode + step,
//! the current page's control, then a fixed page bar (TUNE VOL BAND MODE).
//! The page bar never moves or resizes between pages (shack UI rule).

use core::fmt::Write as _;

use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};
use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Circle, PrimitiveStyle, Rectangle, RoundedRectangle},
};
use heapless::String;
use smart_leds::RGB8;
use u8g2_fonts::{
    FontRenderer, fonts,
    types::{FontColor, HorizontalAlignment, VerticalPosition},
};

use crate::{
    display::{Frame, Panel},
    hw::{self, Buzz, EVENTS, Event, RING, RING_LEDS},
    portal,
    radio::{self, BANDS, CMDS, Cmd, Link, Mode, band_of},
    shared,
};

const BG: Rgb565 = Rgb565::BLACK;
const FG: Rgb565 = Rgb565::new(28, 58, 28); // near white
const DIM: Rgb565 = Rgb565::new(16, 32, 16);
const ACCENT: Rgb565 = Rgb565::new(4, 50, 31); // cyan-ish
const OK: Rgb565 = Rgb565::new(6, 50, 8);
const WARN: Rgb565 = Rgb565::new(31, 44, 0);
const BAD: Rgb565 = Rgb565::new(31, 12, 8);
const BTN: Rgb565 = Rgb565::new(4, 10, 6);

const F_SMALL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR12_tr>();
const F_TINY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR10_tr>();
const F_MID: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB14_tr>();
const F_BIG: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso32_tn>();
const F_PAGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB24_tr>();

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Tune,
    Volume,
    Band,
    Mode,
}

const PAGES: [(Page, &str); 4] = [(Page::Tune, "TUNE"), (Page::Volume, "VOL"), (Page::Band, "BAND"), (Page::Mode, "MODE")];
const STEPS: [u32; 4] = [10, 100, 1_000, 10_000];

// Page bar geometry: fixed for every page.
const BAR_Y: i32 = 268;
const BAR_H: u32 = 32;
const BTN_W: u32 = 60;
const BTN_X0: i32 = 52;
const BTN_PITCH: i32 = 64;
// Frequency touch target (tap = next step size).
const FREQ_Y0: i32 = 118;
const FREQ_Y1: i32 = 178;

pub struct Ui {
    page: Page,
    step_idx: usize,
    led_ring: bool,
    last_detent: Instant,
}

impl Ui {
    pub fn new(led_ring: bool) -> Self {
        Self { page: Page::Tune, step_idx: 1, led_ring, last_detent: Instant::from_ticks(0) }
    }

    pub async fn run(mut self, mut panel: Panel, mut fb: Frame) -> ! {
        self.draw(&mut fb);
        panel.flush(&fb);
        panel.backlight(true);
        let mut last_draw = Instant::now();
        loop {
            match select(EVENTS.receive(), radio::CHANGED.wait()).await {
                Either::First(ev) => self.on_event(ev),
                Either::Second(()) => {}
            }
            // Coalesce bursts (fast spins, status floods) to ~30 frames/s.
            let since = last_draw.elapsed();
            if since < Duration::from_millis(33) {
                Timer::after(Duration::from_millis(33) - since).await;
                while let Ok(ev) = EVENTS.try_receive() {
                    self.on_event(ev);
                }
            }
            self.draw(&mut fb);
            panel.flush(&fb);
            self.ring();
            last_draw = Instant::now();
        }
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Knob { dir, at } => {
                let gap = at.saturating_duration_since(self.last_detent);
                self.last_detent = at;
                hw::HAPTIC.signal(Buzz::Tick);
                self.knob(dir as i32, gap);
            }
            Event::Tap { x, y } => {
                hw::HAPTIC.signal(Buzz::Click);
                self.tap(x as i32, y as i32);
            }
            Event::LongPress { .. } => {}
            Event::Hold5s => {
                hw::HAPTIC.signal(Buzz::Click);
                let mut st = shared::settings();
                st.force_setup = true;
                if shared::save_settings(st) {
                    log::info!("5 s hold: restarting into setup mode");
                    esp_hal::system::software_reset();
                }
            }
        }
    }

    fn knob(&mut self, dir: i32, gap: Duration) {
        let st = radio::snapshot();
        match self.page {
            Page::Tune => {
                if st.freq_hz == 0 {
                    return;
                }
                let step = STEPS[self.step_idx];
                // Spin faster, move further.
                let mult = match gap.as_millis() {
                    0..=35 => 10,
                    36..=70 => 4,
                    _ => 1,
                };
                let step = step * mult;
                let f = st.freq_hz;
                let new = if dir > 0 { (f / step + 1) * step } else { f.div_ceil(step).saturating_sub(1) * step };
                let new = new.clamp(30_000, 54_000_000);
                radio::update(|s| {
                    s.set_freq(new);
                    s.local_tune_at = Some(Instant::now());
                });
                let _ = CMDS.try_send(Cmd::Tune(new));
            }
            Page::Volume => {
                let v = (st.volume as i32 + dir * 2).clamp(0, 100) as u8;
                radio::update(|s| s.volume = v);
                let _ = CMDS.try_send(Cmd::Volume(v));
            }
            Page::Band => {
                let cur = band_of(st.freq_hz).map(|b| b as i32).unwrap_or_else(|| {
                    // Outside the ham bands: start from the nearest one below.
                    BANDS.iter().rposition(|b| b.lo_hz <= st.freq_hz).map(|b| b as i32).unwrap_or(-1)
                        + if dir > 0 { 0 } else { 1 }
                });
                let next = (cur + dir).rem_euclid(BANDS.len() as i32) as usize;
                let hz = st.band_memory[next];
                radio::update(|s| {
                    s.set_freq(hz);
                    s.local_tune_at = Some(Instant::now());
                });
                let _ = CMDS.try_send(Cmd::Tune(hz));
            }
            Page::Mode => {
                let cur = st.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m)).unwrap_or(0) as i32;
                let m = Mode::ALL[(cur + dir).rem_euclid(Mode::ALL.len() as i32) as usize];
                radio::update(|s| s.mode = Some(m));
                let _ = CMDS.try_send(Cmd::Mode(m));
            }
        }
    }

    fn tap(&mut self, x: i32, y: i32) {
        if (BAR_Y..BAR_Y + BAR_H as i32).contains(&y) {
            for (i, (p, _)) in PAGES.iter().enumerate() {
                let x0 = BTN_X0 + i as i32 * BTN_PITCH;
                if (x0..x0 + BTN_W as i32).contains(&x) {
                    self.page = *p;
                }
            }
        } else if (FREQ_Y0..FREQ_Y1).contains(&y) && self.page == Page::Tune {
            self.step_idx = (self.step_idx + 1) % STEPS.len();
        }
    }

    fn draw(&self, fb: &mut Frame) {
        let st = radio::snapshot();
        let _ = fb.clear(BG);

        // Thin rim in the page colour.
        let _ = Circle::with_center(Point::new(180, 180), 356)
            .into_styled(PrimitiveStyle::with_stroke(DIM, 2))
            .draw(fb);

        // Status line.
        let col = match st.link {
            Link::Up => OK,
            Link::Connecting => WARN,
            Link::NoWifi => BAD,
        };
        let label: &str = if st.label.is_empty() {
            match st.link {
                Link::NoWifi => "No Wi-Fi",
                Link::Connecting => "Connecting",
                Link::Up => "Connected",
            }
        } else {
            &st.label
        };
        text(fb, &F_SMALL, label, 180, 66, col);

        // Band.
        if let Some(b) = band_of(st.freq_hz) {
            text(fb, &F_MID, BANDS[b].name, 180, 102, DIM);
        }

        // Frequency "14.074.000".
        let mut f: String<16> = String::new();
        if st.freq_hz == 0 {
            let _ = f.push_str("--.---.---");
        } else {
            let mhz = st.freq_hz / 1_000_000;
            let khz = (st.freq_hz / 1_000) % 1_000;
            let hz = st.freq_hz % 1_000;
            let _ = write!(f, "{mhz}.{khz:03}.{hz:03}");
        }
        text(fb, &F_BIG, &f, 180, 166, FG);

        // Mode and step.
        let mut line: String<32> = String::new();
        let _ = write!(line, "{}    step {}", st.mode.map(|m| m.flex_name()).unwrap_or("---"), step_name(STEPS[self.step_idx]));
        text(fb, &F_SMALL, &line, 180, 204, ACCENT);

        // Page content.
        match self.page {
            Page::Tune => text(fb, &F_TINY, "tap frequency: step size", 180, 240, DIM),
            Page::Volume => {
                let w = 200u32;
                let _ = RoundedRectangle::with_equal_corners(
                    Rectangle::new(Point::new(80, 226), Size::new(w, 16)),
                    Size::new(4, 4),
                )
                .into_styled(PrimitiveStyle::with_stroke(DIM, 1))
                .draw(fb);
                let fill = w.saturating_sub(4) * st.volume as u32 / 100;
                let _ = Rectangle::new(Point::new(82, 228), Size::new(fill, 12))
                    .into_styled(PrimitiveStyle::with_fill(OK))
                    .draw(fb);
                let mut v: String<8> = String::new();
                let _ = write!(v, "{}%", st.volume);
                text(fb, &F_TINY, &v, 180, 258, DIM);
            }
            Page::Band => {
                let name = band_of(st.freq_hz).map(|b| BANDS[b].name).unwrap_or("--");
                text(fb, &F_PAGE, name, 180, 252, FG);
            }
            Page::Mode => {
                text(fb, &F_PAGE, st.mode.map(|m| m.flex_name()).unwrap_or("---"), 180, 252, FG);
            }
        }

        // Page bar: same slots, same size, on every page.
        for (i, (p, name)) in PAGES.iter().enumerate() {
            let x0 = BTN_X0 + i as i32 * BTN_PITCH;
            let sel = *p == self.page;
            let _ = RoundedRectangle::with_equal_corners(
                Rectangle::new(Point::new(x0, BAR_Y), Size::new(BTN_W, BAR_H)),
                Size::new(8, 8),
            )
            .into_styled(PrimitiveStyle::with_fill(if sel { ACCENT } else { BTN }))
            .draw(fb);
            text(fb, &F_TINY, name, x0 + BTN_W as i32 / 2, BAR_Y + 21, if sel { BG } else { FG });
        }

        // The dial's own address, for the settings page.
        let ip = shared::ip();
        if !ip.is_empty() {
            text(fb, &F_TINY, &ip, 180, 326, DIM);
        }
    }

    fn ring(&self) {
        if !self.led_ring {
            RING.signal([RGB8::default(); RING_LEDS]);
            return;
        }
        let st = radio::snapshot();
        // Levels out of 255. madpsy's 40 was barely visible on Manoj's board
        // (the ring sits behind the knob's diffuser), so the lit LEDs run near
        // full and the idle track at about 10 %.
        let track = RGB8::new(10, 14, 28);
        let mut leds = [track; RING_LEDS];
        if st.link != Link::Up {
            leds = [RGB8::new(60, 0, 0); RING_LEDS];
        } else {
            match self.page {
                Page::Tune => {
                    // A bright dot with dim neighbours that walks round as you tune.
                    let pos = (st.freq_hz / STEPS[self.step_idx]) as usize % RING_LEDS;
                    leds[(pos + RING_LEDS - 1) % RING_LEDS] = RGB8::new(0, 50, 70);
                    leds[(pos + 1) % RING_LEDS] = RGB8::new(0, 50, 70);
                    leds[pos] = RGB8::new(0, 200, 255);
                }
                Page::Volume => {
                    let n = (st.volume as usize * RING_LEDS).div_ceil(100);
                    for l in leds.iter_mut().take(n) {
                        *l = RGB8::new(0, 220, 40);
                    }
                }
                Page::Band => {
                    if let Some(b) = band_of(st.freq_hz) {
                        leds[b % RING_LEDS] = RGB8::new(255, 140, 0);
                    }
                }
                Page::Mode => {
                    if let Some(i) = st.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m)) {
                        leds[i % RING_LEDS] = RGB8::new(170, 0, 255);
                    }
                }
            }
        }
        RING.signal(leds);
    }
}

fn step_name(hz: u32) -> &'static str {
    match hz {
        10 => "10 Hz",
        100 => "100 Hz",
        1_000 => "1 kHz",
        _ => "10 kHz",
    }
}

fn text(fb: &mut Frame, font: &FontRenderer, s: &str, x: i32, y: i32, c: Rgb565) {
    let _ = font.render_aligned(
        s,
        Point::new(x, y),
        VerticalPosition::Baseline,
        HorizontalAlignment::Center,
        FontColor::Transparent(c),
        fb,
    );
}

/// Setup mode: tell the operator how to reach the web page, then idle.
pub async fn setup_screen(mut panel: Panel, mut fb: Frame) -> ! {
    let _ = fb.clear(BG);
    text(&mut fb, &F_MID, "Setup", 180, 80, ACCENT);
    text(&mut fb, &F_SMALL, "Join Wi-Fi", 180, 128, DIM);
    text(&mut fb, &F_SMALL, portal::AP_SSID, 180, 156, FG);
    text(&mut fb, &F_SMALL, "password", 180, 196, DIM);
    text(&mut fb, &F_SMALL, portal::AP_PASS, 180, 224, FG);
    text(&mut fb, &F_SMALL, "then open", 180, 264, DIM);
    text(&mut fb, &F_SMALL, portal::AP_IP_STR, 180, 292, FG);
    panel.flush(&fb);
    panel.backlight(true);
    loop {
        Timer::after(Duration::from_secs(3600)).await;
    }
}
