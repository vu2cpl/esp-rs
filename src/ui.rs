//! Screen, knob behaviour and LED ring.
//!
//! Layout (360x360 round, design "A" with the "B" colours): a VFO scale of
//! ticks round the top of the rim that glides as you tune, band and mode
//! pills, the big frequency, the page's own control, then a fixed page bar
//! (TUNE VOL BAND MODE HA) and the link status. The page bar never moves or
//! resizes between pages (shack UI rule).
//!
//! The HA pages swap the scale, pills and frequency for Home Assistant
//! entities, one page per `Dial: ...` label in HA (tap HA again for the next
//! page). The knob scrolls; a tap toggles lights at once, while switches,
//! scripts and buttons need a second tap within 3 s. A tap on an
//! input_number (the rotator target) lets the knob set it and a second tap
//! sends it; a long press on a dimmable light lets the knob dim it. The page
//! bar and the status lines below it stay where they are.
//!
//! Animation: the scale follows `disp_hz`, which eases towards the radio's
//! frequency each frame, so a detent slides the scale and a band change spins
//! it. The digits always show the exact frequency. Frames run at ~30/s only
//! while something moves; otherwise the screen redraws on events alone.

use core::fmt::Write as _;

use embassy_futures::select::{Either3, select3};
use embassy_time::{Duration, Instant, Timer};
use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Circle, Line, PrimitiveStyle, Rectangle, RoundedRectangle, Triangle},
};
use heapless::String;
use smart_leds::RGB8;
use u8g2_fonts::{
    FontRenderer, fonts,
    types::{FontColor, HorizontalAlignment, VerticalPosition},
};

use crate::{
    display::{Frame, Panel},
    ha::{self, HaLink, Kind},
    hw::{self, Buzz, EVENTS, Event, RING, RING_LEDS},
    portal,
    radio::{self, BANDS, CMDS, Cmd, Link, Mode, band_of},
    shared,
};

// Colours from design B (deep navy, teal accent).
const BG: Rgb565 = Rgb565::new(0, 2, 2); // #070b12
const FG: Rgb565 = Rgb565::WHITE;
const MUTED: Rgb565 = Rgb565::new(15, 36, 22); // #7f93b0
const DIM: Rgb565 = Rgb565::new(11, 27, 16); // #5a6c86
const FAINT: Rgb565 = Rgb565::new(5, 14, 10); // scale minor ticks
const ACCENT: Rgb565 = Rgb565::new(5, 52, 22); // #2fd3b4 teal
const ACCENT_BG: Rgb565 = Rgb565::new(2, 14, 6); // #123a35
const ACCENT_ON: Rgb565 = Rgb565::new(0, 12, 5); // #06302a
const BLUE: Rgb565 = Rgb565::new(15, 49, 31); // #7cc4ff
const BLUE_BG: Rgb565 = Rgb565::new(3, 10, 6); // #1d2a36
const BTN: Rgb565 = Rgb565::new(2, 6, 5); // #111a28
const BTN_TXT: Rgb565 = Rgb565::new(17, 40, 23); // #8fa2bf
const TRACK: Rgb565 = Rgb565::new(2, 9, 7); // #16243a
const WARN: Rgb565 = Rgb565::new(31, 44, 0);
const BAD: Rgb565 = Rgb565::new(31, 12, 8);

const F_TINY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR08_tr>();
const F_SMALL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR10_tr>();
const F_PILL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB12_tr>();
const F_MID: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR14_tr>();
const F_SCALE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvR12_tr>();
const F_BIG: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso42_tn>();
const F_SUB: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tn>();
const F_PAGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_helvB18_tr>();

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Tune,
    Volume,
    Band,
    Mode,
    Ha,
}

const PAGES: [(Page, &str); 5] =
    [(Page::Tune, "TUNE"), (Page::Volume, "VOL"), (Page::Band, "BAND"), (Page::Mode, "MODE"), (Page::Ha, "HA")];
const STEPS: [u32; 4] = [10, 100, 1_000, 10_000];

// Page bar geometry: fixed for every page.
const BAR_Y: i32 = 268;
const BAR_H: u32 = 32;
// Five 48 px buttons, 4 px apart, centred: x 52..308 (the round screen is
// 268 px wide at the bar's bottom edge).
const BTN_W: u32 = 48;
const BTN_X0: i32 = 52;
const BTN_PITCH: i32 = 52;
// HA page: a tap in this band acts on the selected entity.
const HA_Y0: i32 = 100;
const HA_Y1: i32 = 255;
// Frequency touch target (tap = next step size).
const FREQ_Y0: i32 = 110;
const FREQ_Y1: i32 = 205;

// VFO scale: ticks on the rim over +-SCALE_HALF degrees from 12 o'clock.
const CX: f32 = 180.0;
const CY: f32 = 180.0;
const SCALE_HALF: f32 = 100.0;
/// Degrees between labelled (major) ticks; 5 minor ticks per major.
const MAJOR_DEG: f32 = 24.0;
const FRAME: Duration = Duration::from_millis(20);
/// Rows the scale can touch (its ends reach y 210 at +-100 degrees).
const SCALE_ROWS: usize = 214;

pub struct Ui {
    page: Page,
    step_idx: usize,
    led_ring: bool,
    last_detent: Instant,
    /// Frequency the scale shows, x16 for sub-Hz easing. Glides to the radio's.
    disp_x16: i64,
    /// HA: which page (a `Dial: ...` label in HA) and which entity on it.
    ha_page: usize,
    ha_sel: usize,
    /// A risky entity tapped once: a second tap on it within ARM_FOR acts.
    armed: Option<(String<64>, Instant)>,
    /// The knob is setting a light's brightness or an input_number.
    edit: Option<Edit>,
}

struct Edit {
    id: String<64>,
    /// Brightness in percent, or the input_number's value.
    value: i32,
    dim: bool,
    /// Last touch of the knob; the edit ends after EDIT_IDLE.
    at: Instant,
}

/// A confirm tap must come this soon after the first.
const ARM_FOR: Duration = Duration::from_secs(3);
/// An edit with the knob left alone this long ends (a number unsent).
const EDIT_IDLE: Duration = Duration::from_secs(10);

impl Ui {
    pub fn new(led_ring: bool) -> Self {
        Self {
            page: Page::Tune,
            step_idx: 1,
            led_ring,
            last_detent: Instant::from_ticks(0),
            disp_x16: 0,
            ha_page: 0,
            ha_sel: 0,
            armed: None,
            edit: None,
        }
    }

    /// When an armed tap or an edit runs out (the screen must redraw then).
    fn wake_at(&self) -> Instant {
        let far = Instant::now() + Duration::from_secs(3600);
        let a = self.armed.as_ref().map(|(_, t)| *t + ARM_FOR).unwrap_or(far);
        let e = self.edit.as_ref().map(|e| e.at + EDIT_IDLE).unwrap_or(far);
        a.min(e).min(far)
    }

    fn expire(&mut self) {
        let now = Instant::now();
        if self.armed.as_ref().is_some_and(|(_, t)| now >= *t + ARM_FOR) {
            self.armed = None;
        }
        if self.edit.as_ref().is_some_and(|e| now >= e.at + EDIT_IDLE) {
            self.edit = None;
        }
    }

    /// The HA page index, kept inside the pages HA has now.
    fn ha_cur(&self, h: &ha::HaState) -> usize {
        self.ha_page.min(h.pages.len().saturating_sub(1))
    }

    pub async fn run(mut self, mut panel: Panel, mut fb: Frame) -> ! {
        self.draw(&mut fb, false);
        panel.flush(&fb);
        panel.backlight(true);
        let mut frames = 0u32;
        let (mut draw_us, mut flush_us) = (0u64, 0u64);
        let mut fps_at = Instant::now();
        let mut last = Instant::now();
        let mut bottom_key = self.bottom_key();
        loop {
            let st = radio::snapshot();
            let connecting = st.link == Link::Connecting;
            let deadline = last + FRAME;
            if self.moving(&st) || connecting {
                match select3(EVENTS.receive(), radio::CHANGED.wait(), Timer::at(deadline)).await {
                    Either3::First(ev) => self.on_event(ev),
                    _ => {}
                }
            } else {
                match select3(EVENTS.receive(), radio::CHANGED.wait(), Timer::at(self.wake_at())).await {
                    Either3::First(ev) => self.on_event(ev),
                    _ => {}
                }
            }
            // Coalesce bursts (fast spins, status floods) into one frame.
            if Instant::now() < deadline {
                Timer::at(deadline).await;
            }
            while let Ok(ev) = EVENTS.try_receive() {
                self.on_event(ev);
            }
            self.expire();
            last = Instant::now();
            self.glide();
            // Tuning only changes the top of the screen: redraw and send just
            // that unless something below it changed (or the dot pulses).
            let key = self.bottom_key();
            let full = key != bottom_key || connecting || self.page == Page::Ha;
            bottom_key = key;
            let a = Instant::now();
            self.draw(&mut fb, !full);
            let b = Instant::now();
            if full {
                panel.flush(&fb);
            } else {
                panel.flush_rows(&fb, 0, SCALE_ROWS);
            }
            draw_us += (b - a).as_micros();
            flush_us += b.elapsed().as_micros();
            self.ring();
            frames += 1;
            if fps_at.elapsed() > Duration::from_secs(10) {
                let n = frames.max(1) as u64;
                log::info!("ui: {} frames in 10 s, draw {} us, flush {} us", frames, draw_us / n, flush_us / n);
                frames = 0;
                (draw_us, flush_us) = (0, 0);
                fps_at = Instant::now();
            }
        }
    }

    /// Fingerprint of everything drawn below SCALE_ROWS.
    fn bottom_key(&self) -> u64 {
        let st = radio::snapshot();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |b: &[u8]| {
            for &x in b {
                h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3);
            }
        };
        let page = PAGES.iter().position(|(p, _)| *p == self.page).unwrap_or(0) as u8;
        let band = band_of(st.freq_hz).map(|b| b as u8 + 1).unwrap_or(0);
        let mode = st.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m)).map(|i| i as u8 + 1).unwrap_or(0);
        let link = match st.link {
            Link::Up => 0u8,
            Link::Connecting => 1,
            Link::NoWifi => 2,
        };
        let (bp, bc) = crate::battery::get().map(|b| (b.percent, b.charging as u8)).unwrap_or((255, 0));
        mix(&[page, self.step_idx as u8, st.volume, band, mode, link, bp, bc]);
        mix(st.label.as_bytes());
        mix(shared::ip().as_bytes());
        if self.page == Page::Ha {
            let h = ha::snapshot();
            let ed = self.edit.as_ref().map(|e| e.value).unwrap_or(-1);
            mix(&[self.ha_page as u8, self.ha_sel as u8, h.link as u8, self.armed.is_some() as u8]);
            mix(&ed.to_le_bytes());
            for e in &h.entities {
                mix(e.name.as_bytes());
                mix(e.state.as_bytes());
                mix(e.unit.as_bytes());
            }
        }
        h
    }

    fn moving(&self, st: &radio::RadioState) -> bool {
        st.freq_hz != 0 && self.disp_x16 != (st.freq_hz as i64) * 16
    }

    /// Move the scale towards the radio's frequency. Knob tuning lands at
    /// once (the scale must keep up with the hand); only bigger jumps, such as
    /// a band change or tuning from the radio, glide, and quickly.
    fn glide(&mut self) {
        let target = radio::snapshot().freq_hz as i64 * 16;
        if target == 0 {
            return;
        }
        let d = target - self.disp_x16;
        let step = STEPS[self.step_idx] as i64 * 16;
        let major = step * 10;
        if self.disp_x16 == 0 || d.abs() <= step {
            // One plain detent: land at once, the hand expects it.
            self.disp_x16 = target;
        } else if d.abs() > major * 40 {
            // Far away (band change): start the spin a few divisions short.
            self.disp_x16 = target - d.signum() * major * 8;
        } else {
            // Accelerated spins and jumps slide: 55 % of the way each 20 ms
            // frame, settled in ~80 ms, instead of jumping several divisions.
            let mv = d * 11 / 20;
            self.disp_x16 += if mv == 0 { d } else { mv };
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
            Event::LongPress { y, .. } => {
                if self.page == Page::Ha && (HA_Y0..HA_Y1).contains(&(y as i32)) {
                    hw::HAPTIC.signal(Buzz::Click);
                    self.ha_long();
                }
            }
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
                radio::update(|s| s.local_freq(new));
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
                radio::update(|s| s.local_freq(hz));
                let _ = CMDS.try_send(Cmd::Tune(hz));
            }
            Page::Mode => {
                let cur = st.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m)).unwrap_or(0) as i32;
                let m = Mode::ALL[(cur + dir).rem_euclid(Mode::ALL.len() as i32) as usize];
                radio::update(|s| s.mode = Some(m));
                let _ = CMDS.try_send(Cmd::Mode(m));
            }
            Page::Ha => {
                let mult = match gap.as_millis() {
                    0..=35 => 10,
                    36..=70 => 4,
                    _ => 1,
                };
                let h = ha::snapshot();
                if let Some(ed) = self.edit.as_mut() {
                    ed.at = Instant::now();
                    if ed.dim {
                        ed.value = (ed.value + dir * 5 * mult.min(4)).clamp(0, 100);
                        ha::DIM.signal((ed.id.clone(), ed.value as u8));
                    } else if let Some(n) = h.entities.iter().find(|e| e.id == ed.id).and_then(|e| e.num) {
                        let v = ed.value + dir * n.step * mult;
                        let span = n.max - n.min + n.step;
                        // A heading (0..359) wraps round; other numbers stop at the ends.
                        ed.value = if span == 360 { n.min + (v - n.min).rem_euclid(span) } else { v.clamp(n.min, n.max) };
                    }
                    return;
                }
                self.armed = None;
                let n = h.page(self.ha_cur(&h)).len() as i32;
                if n > 0 {
                    self.ha_sel = (self.ha_sel as i32 + dir).rem_euclid(n) as usize;
                }
            }
        }
    }

    /// A tap on the HA entity: act, arm a confirm, or start/end an edit.
    fn ha_tap(&mut self) {
        let h = ha::snapshot();
        if h.link != HaLink::Up {
            return;
        }
        if let Some(ed) = self.edit.take() {
            if !ed.dim {
                let _ = ha::CMDS.try_send(ha::Cmd { id: ed.id, op: ha::Op::Set(ed.value) });
            }
            return;
        }
        let Some(e) = h.page(self.ha_cur(&h)).get(self.ha_sel) else { return };
        let tap = || ha::CMDS.try_send(ha::Cmd { id: e.id.clone(), op: ha::Op::Tap });
        match e.kind {
            Kind::ReadOnly => {}
            Kind::Number => {
                if let Some(n) = e.num {
                    let value = e.value().unwrap_or(n.min).clamp(n.min, n.max);
                    self.edit = Some(Edit { id: e.id.clone(), value, dim: false, at: Instant::now() });
                }
            }
            _ if e.confirm => {
                let now = Instant::now();
                if self.armed.as_ref().is_some_and(|(id, t)| *id == e.id && now < *t + ARM_FOR) {
                    self.armed = None;
                    let _ = tap();
                } else {
                    self.armed = Some((e.id.clone(), now));
                }
            }
            _ => {
                let _ = tap();
            }
        }
    }

    /// A long press on a dimmable light: the knob sets its brightness. A
    /// long press while editing ends the edit (a number unsent).
    fn ha_long(&mut self) {
        if self.edit.take().is_some() {
            return;
        }
        let h = ha::snapshot();
        if h.link != HaLink::Up {
            return;
        }
        if let Some(e) = h.page(self.ha_cur(&h)).get(self.ha_sel)
            && let Some(l) = e.level
        {
            let pct = if e.is_on() { (l as i32 * 100 + 127) / 255 } else { 0 };
            self.armed = None;
            self.edit = Some(Edit { id: e.id.clone(), value: pct, dim: true, at: Instant::now() });
        }
    }

    fn tap(&mut self, x: i32, y: i32) {
        if (BAR_Y..BAR_Y + BAR_H as i32).contains(&y) {
            for (i, (p, _)) in PAGES.iter().enumerate() {
                let x0 = BTN_X0 + i as i32 * BTN_PITCH;
                if (x0..x0 + BTN_W as i32).contains(&x) {
                    if *p == Page::Ha && self.page == Page::Ha {
                        // HA again: the next HA page.
                        let h = ha::snapshot();
                        self.ha_page = (self.ha_cur(&h) + 1) % h.pages.len().max(1);
                        self.ha_sel = 0;
                    }
                    self.page = *p;
                    self.armed = None;
                    self.edit = None;
                }
            }
            ha::VISIBLE.store(self.page == Page::Ha, core::sync::atomic::Ordering::Relaxed);
            if self.page == Page::Ha {
                // Read HA now rather than at the end of the slow poll.
                ha::WAKE.signal(());
            }
        } else if self.page == Page::Ha && (HA_Y0..HA_Y1).contains(&y) {
            self.ha_tap();
        } else if (FREQ_Y0..FREQ_Y1).contains(&y) && self.page == Page::Tune {
            self.step_idx = (self.step_idx + 1) % STEPS.len();
        }
    }

    /// Draw the frame. `top_only` redraws just the rows above SCALE_ROWS
    /// (scale, pills, frequency), for frames where nothing below changed.
    fn draw(&self, fb: &mut Frame, top_only: bool) {
        let st = radio::snapshot();
        if top_only && self.page != Page::Ha {
            let _ = fb.fill_solid(&Rectangle::new(Point::zero(), Size::new(360, SCALE_ROWS as u32)), BG);
        } else {
            let _ = fb.clear(BG);
        }

        if self.page == Page::Ha {
            self.draw_ha(fb);
            self.draw_bottom(fb, &st);
            return;
        }

        self.draw_scale(fb, &st);

        // Band and mode pills.
        let band = band_of(st.freq_hz).map(|b| BANDS[b].name).unwrap_or("--");
        let mode = st.mode.map(|m| m.flex_name()).unwrap_or("---");
        pill(fb, 116, 74, 60, band, BLUE_BG, BLUE);
        pill(fb, 184, 74, 60, mode, ACCENT_BG, ACCENT);

        // Frequency: "14.074" big, "000 Hz" under it.
        if st.freq_hz == 0 {
            text(fb, &F_BIG, "--.---", 180, 160, DIM);
        } else {
            let mut f: String<12> = String::new();
            let _ = write!(f, "{}.{:03}", st.freq_hz / 1_000_000, (st.freq_hz / 1_000) % 1_000);
            text(fb, &F_BIG, &f, 180, 160, FG);
            let mut h: String<6> = String::new();
            let _ = write!(h, "{:03}", st.freq_hz % 1_000);
            text_at(fb, &F_SUB, &h, 194, 196, ACCENT, HorizontalAlignment::Right);
            text_at(fb, &F_MID, "Hz", 200, 196, DIM, HorizontalAlignment::Left);
        }

        if top_only {
            return;
        }

        // The page's own control, between the frequency and the page bar.
        match self.page {
            Page::Tune => {
                let mut l: String<24> = String::new();
                let _ = write!(l, "step {}", step_name(STEPS[self.step_idx]));
                text(fb, &F_SMALL, &l, 180, 236, MUTED);
            }
            Page::Volume => {
                let (x0, w) = (90i32, 180u32);
                let _ = RoundedRectangle::with_equal_corners(Rectangle::new(Point::new(x0, 222), Size::new(w, 12)), Size::new(6, 6))
                    .into_styled(PrimitiveStyle::with_fill(TRACK))
                    .draw(fb);
                let fill = w * st.volume as u32 / 100;
                if fill > 0 {
                    let _ = RoundedRectangle::with_equal_corners(Rectangle::new(Point::new(x0, 222), Size::new(fill.max(12), 12)), Size::new(6, 6))
                        .into_styled(PrimitiveStyle::with_fill(ACCENT))
                        .draw(fb);
                }
                let mut v: String<12> = String::new();
                let _ = write!(v, "volume {}%", st.volume);
                text(fb, &F_SMALL, &v, 180, 254, MUTED);
            }
            Page::Band => {
                let cur = band_of(st.freq_hz);
                carousel(fb, cur.map(|i| i as i32), BANDS.len() as i32, |i| BANDS[i as usize].name);
            }
            Page::Mode => {
                let cur = st.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m));
                carousel(fb, cur.map(|i| i as i32), Mode::ALL.len() as i32, |i| Mode::ALL[i as usize].flex_name());
            }
            Page::Ha => {}
        }
        self.draw_bottom(fb, &st);
    }

    /// Page bar, link status and battery/IP line: identical on every page.
    fn draw_bottom(&self, fb: &mut Frame, st: &radio::RadioState) {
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
            text(fb, &F_SMALL, name, x0 + BTN_W as i32 / 2, BAR_Y + 21, if sel { ACCENT_ON } else { BTN_TXT });
        }

        // Link status with a dot (pulses while connecting), then the dial's IP.
        let (dot, label): (Rgb565, &str) = match st.link {
            Link::Up => (ACCENT, if st.label.is_empty() { "Connected" } else { &st.label }),
            Link::Connecting => (pulse(WARN), if st.label.is_empty() { "Connecting" } else { &st.label }),
            Link::NoWifi => (BAD, "No Wi-Fi"),
        };
        let w = F_SMALL
            .get_rendered_dimensions(label, Point::zero(), VerticalPosition::Baseline)
            .ok()
            .and_then(|d| d.bounding_box)
            .map(|b| b.size.width as i32)
            .unwrap_or(80);
        let x0 = 180 - (w + 12) / 2;
        let _ = Circle::with_center(Point::new(x0 + 4, 314), 8).into_styled(PrimitiveStyle::with_fill(dot)).draw(fb);
        text_at(fb, &F_SMALL, label, x0 + 12, 318, MUTED, HorizontalAlignment::Left);

        // Battery icon and percent, then the dial's IP, on one line.
        let ip = shared::ip();
        let mut line: String<32> = String::new();
        let bat = crate::battery::get();
        if let Some(b) = bat {
            let _ = write!(line, "{}%", b.percent);
        }
        if !ip.is_empty() {
            let _ = write!(line, "{}{}", if line.is_empty() { "" } else { "   " }, ip.as_str());
        }
        let tw = F_TINY
            .get_rendered_dimensions(line.as_str(), Point::zero(), VerticalPosition::Baseline)
            .ok()
            .and_then(|d| d.bounding_box)
            .map(|b| b.size.width as i32)
            .unwrap_or(0);
        let icon_w = if bat.is_some() { 24 } else { 0 };
        let x = 180 - (icon_w + tw) / 2;
        if let Some(b) = bat {
            battery_icon(fb, x, 330, b);
        }
        text_at(fb, &F_TINY, &line, x + icon_w, 338, DIM, HorizontalAlignment::Left);
    }

    /// The HA page: the selected entity big, its neighbours dim above and
    /// below, and what a tap will do.
    fn draw_ha(&self, fb: &mut Frame) {
        let h = ha::snapshot();
        let pg = self.ha_cur(&h);
        let ents = h.page(pg);
        let n = ents.len();
        // Title: the page name and where it is among the pages, or what is
        // wrong with the link.
        let mut title: String<32> = String::new();
        let col = match h.link {
            HaLink::Up | HaLink::Off => {
                match h.pages.get(pg) {
                    Some(p) if h.pages.len() > 1 => drop(write!(title, "{}  {}/{}", p.name, pg + 1, h.pages.len())),
                    Some(p) => drop(title.push_str(&p.name)),
                    None => drop(title.push_str("Home Assistant")),
                }
                ACCENT
            }
            other => {
                let (t, c) = match other {
                    HaLink::Connecting => ("HA: connecting", WARN),
                    HaLink::BadToken => ("HA: token refused", BAD),
                    HaLink::NotAdmin => ("HA: token not admin", BAD),
                    _ => ("HA: not reachable", BAD),
                };
                let _ = title.push_str(t);
                c
            }
        };
        text(fb, &F_SMALL, &title, 180, 62, col);

        let help: Option<[&str; 2]> = match h.link {
            HaLink::Off => Some(["Set HA address", "and token on"]),
            HaLink::NotAdmin => Some(["Use an HA admin", "user's token on"]),
            _ if n == 0 && h.link == HaLink::Up => Some(["In HA, label entities", "\"Dial: <page>\""]),
            _ => None,
        };
        if let Some([a, b]) = help {
            text(fb, &F_MID, a, 180, 140, FG);
            text(fb, &F_MID, b, 180, 166, FG);
            if h.link == HaLink::Up {
                text(fb, &F_SMALL, "each label is one page", 180, 200, DIM);
            } else {
                let mut url: String<32> = String::new();
                let _ = write!(url, "http://{}/", shared::ip().as_str());
                text(fb, &F_MID, &url, 180, 204, ACCENT);
            }
            return;
        }
        if n == 0 {
            text(fb, &F_MID, "...", 180, 156, DIM);
            return;
        }
        let sel = self.ha_sel.min(n - 1);
        let mut pos: String<8> = String::new();
        let _ = write!(pos, "{} / {}", sel + 1, n);
        text(fb, &F_TINY, &pos, 180, 82, DIM);

        if n > 1 {
            let prev = &ents[(sel + n - 1) % n];
            text(fb, &F_SMALL, &fit(&F_SMALL, &prev.name, 230), 180, 114, DIM);
        }
        if n > 2 {
            let next = &ents[(sel + 1) % n];
            text(fb, &F_SMALL, &fit(&F_SMALL, &next.name, 230), 180, 254, DIM);
        }

        let e = &ents[sel];
        text(fb, &F_PAGE, &fit(&F_PAGE, &e.name, 280), 180, 156, FG);

        let editing = self.edit.as_ref().filter(|ed| ed.id == e.id);
        let armed = self.armed.as_ref().is_some_and(|(id, _)| *id == e.id);
        let mut v: String<28> = String::new();
        if let Some(ed) = editing {
            // The knob owns this entity: amber pill with the new value.
            let hint = if ed.dim {
                let _ = write!(v, "{}%", ed.value);
                "turn to dim, tap when done"
            } else {
                let _ = write!(v, "{}", ed.value);
                if e.num.is_some_and(|n| n.go) { "turn, then tap to go" } else { "turn, then tap to set" }
            };
            big_pill(fb, &v, WARN, BG);
            text(fb, &F_TINY, hint, 180, 234, WARN);
        } else if e.state.is_empty() {
            text(fb, &F_MID, "...", 180, 206, DIM);
        } else if e.unavailable() {
            text(fb, &F_SMALL, "unavailable", 180, 204, WARN);
        } else if armed {
            big_pill(fb, "TAP AGAIN", WARN, BG);
            text(fb, &F_TINY, "to confirm", 180, 234, WARN);
        } else {
            match e.kind {
                Kind::Toggle => {
                    let on = e.is_on();
                    let (bg, fg) = if on { (ACCENT, ACCENT_ON) } else { (BTN, BTN_TXT) };
                    match (on, e.level) {
                        (true, Some(l)) => drop(write!(v, "ON {}%", (l as u32 * 100 + 127) / 255)),
                        (true, None) => drop(v.push_str("ON")),
                        (false, _) => drop(v.push_str("OFF")),
                    }
                    big_pill(fb, &v, bg, fg);
                    if e.level.is_some() {
                        text(fb, &F_TINY, "hold to dim", 180, 234, DIM);
                    }
                }
                Kind::Run => big_pill(fb, "RUN", BLUE_BG, BLUE),
                Kind::Press => big_pill(fb, "PRESS", BLUE_BG, BLUE),
                Kind::Number => {
                    let _ = write!(v, "{}", e.value().unwrap_or(0));
                    big_pill(fb, &v, BLUE_BG, BLUE);
                    text(fb, &F_TINY, "tap to change", 180, 234, DIM);
                }
                Kind::ReadOnly => {
                    let _ = write!(v, "{}", e.state.as_str());
                    if !e.unit.is_empty() {
                        let _ = write!(v, " {}", e.unit.as_str());
                    }
                    text(fb, &F_MID, &fit(&F_MID, &v, 260), 180, 206, ACCENT);
                }
            }
        }
    }

    /// Rim ticks for the frequencies either side of `disp_hz`. The major
    /// spacing is ten tuning steps, so the scale moves a fixed amount per
    /// detent at every step size.
    fn draw_scale(&self, fb: &mut Frame, st: &radio::RadioState) {
        // Background track, then the ticks over it.
        if st.freq_hz == 0 || self.disp_x16 == 0 {
            return;
        }
        let major = STEPS[self.step_idx] as i64 * 10;
        let minor = major / 5;
        let disp = self.disp_x16 as f32 / 16.0; // f32 is fine for an angle
        let deg_per_hz = MAJOR_DEG / major as f32;
        let span_hz = (SCALE_HALF / deg_per_hz) as i64;
        let d = self.disp_x16 / 16;
        let mut t = (d - span_hz).div_euclid(minor) * minor;
        while t <= d + span_hz + minor {
            let ang = (t as f32 - disp) * deg_per_hz;
            if ang.abs() <= SCALE_HALF {
                let is_major = t.rem_euclid(major) == 0;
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
                    scale_label(&mut l, t as u32, major as u32);
                    text(fb, &F_SCALE, &l, lp.x, lp.y, if near > 0.35 { MUTED } else { DIM });
                }
            }
            t += minor;
        }
        // Pointer: a bright index line at 12 o'clock and a teal notch.
        let _ = Line::new(Point::new(180, 4), Point::new(180, 36))
            .into_styled(PrimitiveStyle::with_stroke(ACCENT, 3))
            .draw(fb);
        let _ = Triangle::new(Point::new(180, 40), Point::new(172, 52), Point::new(188, 52))
            .into_styled(PrimitiveStyle::with_fill(ACCENT))
            .draw(fb);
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
        if self.page == Page::Ha {
            let h = ha::snapshot();
            if matches!(h.link, HaLink::BadToken | HaLink::NotAdmin | HaLink::Down) {
                leds = [RGB8::new(60, 0, 0); RING_LEDS];
            } else if let Some(ed) = &self.edit {
                if ed.dim {
                    // Brightness as a warm bar round the ring.
                    let n = (ed.value as usize * RING_LEDS).div_ceil(100);
                    for l in leds.iter_mut().take(n) {
                        *l = RGB8::new(255, 150, 50);
                    }
                } else if let Some(n) = h.entities.iter().find(|e| e.id == ed.id).and_then(|e| e.num) {
                    // The value as one dot (a heading points its way round).
                    let span = (n.max - n.min + n.step).max(1);
                    let i = ((ed.value - n.min) * RING_LEDS as i32 / span).clamp(0, RING_LEDS as i32 - 1);
                    leds[i as usize] = RGB8::new(255, 150, 0);
                }
            } else {
                // One LED per entity: lit when on, the selected one brighter,
                // red while a confirm tap is pending.
                for (i, e) in h.page(self.ha_cur(&h)).iter().enumerate().take(RING_LEDS) {
                    let sel = i == self.ha_sel;
                    leds[i] = if sel && self.armed.is_some() {
                        RGB8::new(255, 40, 0)
                    } else {
                        match (e.is_on(), sel) {
                            (true, true) => RGB8::new(255, 170, 40),
                            (true, false) => RGB8::new(120, 70, 0),
                            (false, true) => RGB8::new(60, 90, 200),
                            (false, false) => RGB8::new(20, 24, 40),
                        }
                    };
                }
            }
        } else if st.link != Link::Up {
            leds = [RGB8::new(60, 0, 0); RING_LEDS];
        } else {
            match self.page {
                Page::Tune => {
                    // A bright dot with dim neighbours that walks round as you tune.
                    let pos = ((self.disp_x16 / 16) as u64 / STEPS[self.step_idx] as u64) as usize % RING_LEDS;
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
                Page::Ha => {}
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

fn text_at(fb: &mut Frame, font: &FontRenderer, s: &str, x: i32, y: i32, c: Rgb565, align: HorizontalAlignment) {
    let _ = font.render_aligned(s, Point::new(x, y), VerticalPosition::Baseline, align, FontColor::Transparent(c), fb);
}

fn pill(fb: &mut Frame, x: i32, y: i32, w: u32, s: &str, bg: Rgb565, fg: Rgb565) {
    let _ = RoundedRectangle::with_equal_corners(Rectangle::new(Point::new(x, y), Size::new(w, 26)), Size::new(13, 13))
        .into_styled(PrimitiveStyle::with_fill(bg))
        .draw(fb);
    text(fb, &F_PILL, s, x + w as i32 / 2, y + 18, fg);
}

/// The HA page's state button, centred under the entity name.
fn big_pill(fb: &mut Frame, s: &str, bg: Rgb565, fg: Rgb565) {
    let _ = RoundedRectangle::with_equal_corners(Rectangle::new(Point::new(125, 180), Size::new(110, 36)), Size::new(18, 18))
        .into_styled(PrimitiveStyle::with_fill(bg))
        .draw(fb);
    text(fb, &F_PILL, s, 180, 204, fg);
}

fn width(font: &FontRenderer, s: &str) -> i32 {
    font.get_rendered_dimensions(s, Point::zero(), VerticalPosition::Baseline)
        .ok()
        .and_then(|d| d.bounding_box)
        .map(|b| b.size.width as i32)
        .unwrap_or(0)
}

/// `s` cut down (with "..") until it is at most `max` px wide.
fn fit(font: &FontRenderer, s: &str, max: i32) -> String<36> {
    let mut out: String<36> = String::new();
    let _ = out.push_str(&s[..s.len().min(32)]);
    if width(font, &out) <= max {
        return out;
    }
    while !out.is_empty() {
        out.pop();
        let mut t: String<36> = out.clone();
        let _ = t.push_str("..");
        if width(font, &t) <= max {
            return t;
        }
    }
    out
}

/// Current item big in the middle, its neighbours dim either side.
fn carousel(fb: &mut Frame, cur: Option<i32>, n: i32, name: impl Fn(i32) -> &'static str) {
    let Some(c) = cur else {
        text(fb, &F_PAGE, "--", 180, 246, FG);
        return;
    };
    text(fb, &F_SMALL, name((c - 1).rem_euclid(n)), 92, 244, DIM);
    text(fb, &F_SMALL, name((c + 1).rem_euclid(n)), 268, 244, DIM);
    text(fb, &F_PAGE, name(c), 180, 246, FG);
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

/// Phone-style battery: outline, fill to the level, nub; red below 15 %, a
/// white bolt while charging. Top-left at (x, y), 20x10.
fn battery_icon(fb: &mut Frame, x: i32, y: i32, b: crate::battery::Battery) {
    let col = if b.charging {
        ACCENT
    } else if b.percent < 15 {
        BAD
    } else if b.percent < 30 {
        WARN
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

/// A colour breathing at about 1 Hz.
fn pulse(c: Rgb565) -> Rgb565 {
    let ms = Instant::now().as_millis() % 1_000;
    let k = if ms < 500 { ms } else { 1_000 - ms } as u32; // 0..500
    let f = |v: u8, max: u32| ((v as u32 * (150 + k) / 650).min(max)) as u8;
    Rgb565::new(f(c.r(), 31), f(c.g(), 63), f(c.b(), 31))
}

/// Setup mode: tell the operator how to reach the web page, then idle.
pub async fn setup_screen(mut panel: Panel, mut fb: Frame) -> ! {
    let _ = fb.clear(BG);
    text(&mut fb, &F_PAGE, "Setup", 180, 80, ACCENT);
    text(&mut fb, &F_MID, "Join Wi-Fi", 180, 128, DIM);
    text(&mut fb, &F_MID, portal::AP_SSID, 180, 156, FG);
    text(&mut fb, &F_MID, "password", 180, 196, DIM);
    text(&mut fb, &F_MID, portal::AP_PASS, 180, 224, FG);
    text(&mut fb, &F_MID, "then open", 180, 264, DIM);
    text(&mut fb, &F_MID, portal::AP_IP_STR, 180, 292, FG);
    panel.flush(&fb);
    panel.backlight(true);
    loop {
        Timer::after(Duration::from_secs(3600)).await;
    }
}
