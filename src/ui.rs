//! Screen, knob behaviour and LED ring.
//!
//! Layout (360x360 round, design "A" with the "B" colours): a VFO scale of
//! ticks round the top of the rim that glides as you tune, band and mode
//! pills, the big frequency, the page's own control, then a fixed page bar
//! (TUNE VOL BAND MODE HA) and the link status. The page bar never moves or
//! resizes between pages (shack UI rule).
//!
//! The HA pages swap the scale, pills and frequency for Home Assistant
//! entities, one page per `Dial: ...` label in HA. Drawing and the knob/tap
//! rules live in the `dial-view` crate (`view/`), shared with the PNG
//! renderer in `tools/render`; this file feeds them and sends what they
//! return to `ha`. The page bar and the status lines below it stay where
//! they are.
//!
//! Animation: the scale follows `disp_hz`, which eases towards the radio's
//! frequency each frame, so a detent slides the scale and a band change spins
//! it. The digits always show the exact frequency. Frames run at ~30/s only
//! while something moves; otherwise the screen redraws on events alone.

use core::fmt::Write as _;

mod menu;
use menu::{Menu, Saver};

use embassy_futures::select::{Either3, select3};
use embassy_time::{Duration, Instant, Timer};
use dial_view::{
    ha_input::Action,
    ha_view::{self, BAR_H, BAR_Y, BTN_PITCH, BTN_W, BTN_X0, Bat, HaUi},
    flex_view::{self, PAN_END},
    tx_view,
    theme::*,
    uber_view::{self, Page as UPage, UberUi, Waterfall},
    lvfont::{Clip, M40},
};
use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle, RoundedRectangle},
};
use heapless::String;
use smart_leds::RGB8;

use crate::{
    display::{Frame, Panel},
    ha::{self, HaLink, HaState},
    hw::{self, Buzz, EVENTS, Event, RING, RING_LEDS},
    meters, portal,
    radio::{self, BANDS, CMDS, Cmd, Link, band_of, uber::{self, UberCmd}},
    shared,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Tune,
    Volume,
    /// The panadapter's span (Flex TRX; Manoj 2026-12-01: "zoom on
    /// panadapter like uber").
    Zoom,
    Band,
    Mode,
    Ha,
}

const PAGES: [(Page, &str); 6] =
    [(Page::Tune, "TUNE"), (Page::Volume, "VOL"), (Page::Zoom, "ZOOM"), (Page::Band, "BAND"), (Page::Mode, "MODE"), (Page::Ha, "HA")];
/// Tap to tune: the rows under the frequency (scale and upper waterfall,
/// down to the step note), on the Flex TRX picture.
const TAP_TUNE_Y: core::ops::Range<i32> = flex_view::BG_FREQ_Y1..210;
/// The ZOOM page's span is saved this long after the last knob click.
const ZOOM_SAVE: Duration = Duration::from_secs(2);
/// Tuning steps a tap on the frequency cycles through; 0 is AUTO.
const STEPS: [u32; 5] = [0, 10, 100, 1_000, 10_000];
/// AUTO: the step follows spin speed, as on madpsy's UberSDR dial (which
/// multiplies its step x2 / x4 under 70 / 35 ms). Here the step itself
/// changes: (gap below this many ms, step), slow to fast. Slower than the
/// first: 10 Hz. 10 kHz only on a really fast spin (Manoj: too coarse).
const AUTO_LADDER: [(u64, u32); 4] = [(100, 100), (50, 500), (30, 1_000), (12, 10_000)];
/// AUTO drops back to 10 Hz once the knob is still this long.
const AUTO_IDLE: Duration = Duration::from_millis(400);

// HA page: taps above the page bar go to the HA screen.
const HA_Y1: i32 = BAR_Y - 2;
// Frequency touch target (tap = next step size).
const FREQ_Y0: i32 = 110;
const FREQ_Y1: i32 = 205;

const FRAME: Duration = Duration::from_millis(20);
/// The longest one push-to-talk may last.
const PTT_MAX: Duration = Duration::from_secs(180);
/// Rows the scale can touch (its ends reach y 210 at +-100 degrees).
const SCALE_ROWS: usize = 214;

pub struct Ui {
    page: Page,
    step_idx: usize,
    /// The step AUTO is using now (10 Hz when the knob is slow or still).
    auto_hz: u32,
    led_ring: bool,
    last_detent: Instant,
    /// Frequency the scale shows, x16 for sub-Hz easing. Glides to the radio's.
    disp_x16: i64,
    /// HA's state, copied in place each frame while the HA page shows. In
    /// PSRAM (set up in main).
    ha: &'static mut HaState,
    /// What the HA screen has selected, opened or is asking.
    hui: HaUi,
    /// When the yes/no prompt opened (it closes as NO after PROMPT_FOR).
    prompt_at: Instant,
    /// Last knob or tap on the HA page (an opened item closes after OPEN_IDLE).
    ha_touch: Instant,
    /// The TX screen is up (LP-700 sees power or the SPE says TX).
    tx_on: bool,
    /// Push-to-talk is held (Flex TRX), and since when.
    ptt: Option<Instant>,
    /// When it ended: the tap that a short hold also produces is ignored.
    ptt_end: Instant,
    /// When to save the ZOOM page's span (the knob has rested).
    zoom_save_at: Option<Instant>,
    /// TX screen full scale (W): only grows during one transmission.
    tx_scale: f32,
    /// The UberSDR screen (madpsy's Controller screen), full-screen while
    /// UberSDR is in use: its own page, digit, meter...
    uui: UberUi,
    /// The UberSDR screen as last drawn: frequency rows, everything else
    /// (a fingerprint), the state the rim was drawn from, and when.
    u_band: (u32, u32),
    u_rest: u64,
    u_shown: UberUi,
    u_full_at: Instant,
    /// Redraw the whole UberSDR screen next time (after another screen).
    u_full: bool,
    /// The frequency the knob has asked for, shown until the page reports
    /// it (over Bluetooth that can take ~0.5 s): (Hz, last detent).
    u_pred: Option<(u32, Instant)>,
    /// Waterfall lines waiting to be drawn, released one at a time at the
    /// rate they arrive on average: over Bluetooth they come in bursts and
    /// gaps, and drawing a burst at once made the waterfall jerky.
    u_q: heapless::Deque<uber::Line, 6>,
    /// Average time between lines (ms), when the last arrived, next release.
    u_gap_ms: u32,
    u_rx_at: Instant,
    u_due: Instant,
    /// Its spectrum and waterfall (buffers in PSRAM).
    wf: Waterfall<'static>,
    /// Digit tuning: the step to go back to, and detents per click.
    digit_prev: Option<u32>,
    digit_mult: i32,
    /// LED ring SNR level (its own smoothing).
    led_level: f32,
    /// The UberSDR screen's menu (the cog), the list's chosen row (the
    /// roller's band), redraw, and settings changed but not yet saved.
    menu: Menu,
    m_sel: i32,
    m_dirty: bool,
    m_edit: Option<menu::Prefs>,
    /// The receiver list: opened by itself (Back closes the menu), the
    /// menu's chosen row to go back to, and the list version drawn.
    m_auto: bool,
    m_keep: i32,
    m_seen: u32,
    /// The music player's `media::version()` last drawn.
    m_music: u32,
    /// The group open (0 = the top list) and the top list's row it is on.
    m_up: usize,
    m_top: i32,
    /// `ota::seen()` when the menu was drawn.
    m_ota: u32,
    /// Backlight percent (menu: Brightness) and the level last set.
    bright: u8,
    /// Screen saver state, last input, and its settings (mode, saver s,
    /// off s, sleep min); the background setting (Spectrum off stops it).
    saver: Saver,
    idle_at: Instant,
    sv: (u8, u16, u16, u16),
    bg_set: u8,
    /// Deep sleep asked for (the screen and ring go dark first).
    sleeping: bool,
    /// The centre readout's text as last drawn (it redraws at most 5/s).
    u_ro: Option<String<16>>,
    /// The panadapter frame being drawn (Flex TRX), and its number.
    pan: [u8; flex_view::PAN_W],
    pan_seq: u32,
    /// The frame holds a whole Flex TRX picture screen (partial redraws ok).
    bg_ok: bool,
    /// Dial lock (Flex screens): the knob does not tune, a tap on the
    /// frequency does not change the step. Not kept over a restart.
    locked: bool,
    /// The LP-700's peak hold: the highest peak, and when it was set.
    pk_hold: f32,
    pk_at: Instant,
    /// The meter the peak hold belongs to.
    pk_src: Option<meters::Source>,
    /// Since when the TX arc's scale has been larger than needed.
    scale_low: Option<Instant>,
}

/// The TX screen's peak hold lasts this long after its peak.
const PK_HOLD: Duration = Duration::from_millis(2500);

/// UberSDR's tuning steps (v2 `TUNING_STEPS`), for digit tuning.
const U_STEPS: [u32; 9] = [1, 10, 100, 500, 1000, 5000, 9000, 10000, 100000];
/// The knob's acceleration on UberSDR's TUNE page resets after this.
const U_ACCEL_IDLE: Duration = Duration::from_millis(400);
/// How long a predicted frequency stays without the page confirming it.
const U_PRED_HOLD: Duration = Duration::from_millis(1500);

/// The yes/no prompt closes as NO after this.
const PROMPT_FOR: Duration = Duration::from_secs(5);
/// An opened light or the compass closes after this long untouched.
const OPEN_IDLE: Duration = Duration::from_secs(30);
/// An opened light follows HA again once the knob is still this long.
const DIM_SETTLE: Duration = Duration::from_secs(3);

impl Ui {
    pub fn new(led_ring: bool, ha: &'static mut HaState, wf: Waterfall<'static>) -> Self {
        Self {
            page: Page::Tune,
            step_idx: 0,
            auto_hz: 10,
            led_ring,
            last_detent: Instant::from_ticks(0),
            disp_x16: 0,
            ha,
            hui: HaUi::default(),
            prompt_at: Instant::from_ticks(0),
            ha_touch: Instant::from_ticks(0),
            tx_on: false,
            zoom_save_at: None,
            ptt: None,
            ptt_end: Instant::from_ticks(0),
            tx_scale: 0.0,
            uui: UberUi { accel: 1, meter: -5.0, ..Default::default() },
            u_band: (0, 0),
            u_rest: 0,
            u_shown: UberUi::default(),
            u_full_at: Instant::now(),
            u_full: true,
            u_pred: None,
            u_q: heapless::Deque::new(),
            u_gap_ms: 200,
            u_rx_at: Instant::now(),
            u_due: Instant::now(),
            wf,
            digit_prev: None,
            digit_mult: 1,
            led_level: -5.0,
            menu: Menu::Off,
            m_sel: 0,
            m_dirty: false,
            m_edit: None,
            m_auto: false,
            m_keep: 0,
            m_seen: 0,
            m_music: 0,
            m_up: 0,
            m_top: 0,
            m_ota: 0,
            bright: 100,
            saver: Saver::Awake,
            idle_at: Instant::now(),
            sv: (3, 120, 0, 0),
            bg_set: 3,
            sleeping: false,
            u_ro: None,
            pan: [0; flex_view::PAN_W],
            pan_seq: 0,
            bg_ok: false,
            locked: false,
            pk_hold: 0.0,
            pk_at: Instant::from_ticks(0),
            pk_src: None,
            scale_low: None,
        }
    }

    pub fn with_settings(mut self) -> Self {
        // Force the background and readout to be set.
        self.bg_set = u8::MAX;
        self.uui.readout = u8::MAX;
        self.apply_saved();
        // The ZOOM page's span from last time (a span no longer offered
        // falls back to 48 kHz).
        let span = shared::with_settings(|s| s.pan_span);
        let span = if flex_view::SPANS.contains(&span) { span } else { flex_view::SPANS[flex_view::SPAN_DEFAULT] };
        radio::flexaudio::PAN_WANT_SPAN.store(span, core::sync::atomic::Ordering::Relaxed);
        self
    }

    /// The UberSDR screen is showing.
    fn uber(&self) -> bool {
        radio::uber_active() && !self.tx_on
    }

    /// When a prompt or an opened item runs out (the screen must redraw then).
    fn wake_at(&self) -> Instant {
        let far = Instant::now() + Duration::from_secs(3600);
        let mut t = far;
        if let Some(z) = self.zoom_save_at {
            t = t.min(z);
        }
        if self.hui.prompt.is_some() {
            t = t.min(self.prompt_at + PROMPT_FOR);
        }
        if self.hui.open.is_some() {
            t = t.min(self.ha_touch + DIM_SETTLE).min(self.ha_touch + OPEN_IDLE);
        }
        if self.auto_hz > 10 {
            t = t.min(self.last_detent + AUTO_IDLE);
        }
        if radio::uber_active() {
            // The next waterfall line is due.
            if !self.u_q.is_empty() {
                t = t.min(self.u_due);
            }
            // The rim's meter eases down; the knob's acceleration times out.
            let target = uber::state().snr.unwrap_or(-5.0);
            if (self.uui.meter - target).abs() > 0.05 || (self.led_level - target).abs() > 0.05 {
                t = t.min(Instant::now() + Duration::from_millis(33));
            }
            if self.uui.accel > 1 {
                t = t.min(self.last_detent + U_ACCEL_IDLE);
            }
        }
        t = t.min(self.saver_wake_at());
        if let Some(at) = self.ptt {
            t = t.min(at + PTT_MAX);
        }
        if self.tx_on {
            // Check again when the TX screen's hold may have run out.
            t = t.min(Instant::now() + Duration::from_millis(500));
        }
        t.max(Instant::now() + Duration::from_millis(50))
    }

    fn expire(&mut self) {
        let now = Instant::now();
        if self.zoom_save_at.is_some_and(|t| now >= t) {
            self.zoom_save_at = None;
            let span = radio::flexaudio::PAN_WANT_SPAN.load(core::sync::atomic::Ordering::Relaxed);
            if shared::with_settings(|s| s.pan_span) != span {
                shared::update_soon(|s| s.pan_span = span, false);
            }
        }
        if self.auto_hz > 10 && now >= self.last_detent + AUTO_IDLE {
            self.auto_hz = 10;
        }
        if self.hui.prompt.is_some() && now >= self.prompt_at + PROMPT_FOR {
            self.hui.prompt = None;
        }
        if self.hui.open.is_some() && now >= self.ha_touch + OPEN_IDLE {
            self.hui.open = None;
        }
        if self.page == Page::Ha && now >= self.ha_touch + DIM_SETTLE {
            self.hui.sync(&self.ha);
        }
    }

    /// Send what the HA screen asked for.
    fn send(&mut self, a: Option<Action>) {
        let cmd = |id, op| {
            let _ = ha::CMDS.try_send(ha::Cmd { id, op });
        };
        match a {
            None => {}
            Some(Action::Dim(id, pct)) => ha::DIM.signal((id, pct)),
            Some(Action::Tap(id)) => cmd(id, ha::Op::Tap),
            Some(Action::Set(id, v)) => cmd(id, ha::Op::Set(v)),
            Some(Action::Stop(id)) => cmd(id, ha::Op::Stop),
        }
        if self.hui.prompt.is_some() {
            self.prompt_at = Instant::now();
        }
        self.ha_touch = Instant::now();
    }

    pub async fn run(mut self, mut panel: Panel, mut fb: Frame) -> ! {
        let mut lit = self.bright;
        panel.brightness(lit);
        if hw::woke_from_sleep() {
            // The knob woke the dial: straight back to what it was on.
            radio::start(shared::with_settings(|s| s.start_mode));
        } else {
            self.chooser(&mut panel, &mut fb).await;
        }
        self.idle_at = Instant::now();
        self.u_full = true;
        self.draw(&mut fb, false);
        panel.flush(&fb);
        let mut frames = 0u32;
        let (mut draw_us, mut flush_us) = (0u64, 0u64);
        let mut fps_at = Instant::now();
        let mut last = Instant::now();
        let mut bottom_key = self.bottom_key();
        // The menu was up last frame (its rows need a full redraw after).
        let mut menu_shown = false;
        let mut ptt_frame = Instant::from_ticks(0);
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
            if self.page == Page::Ha {
                ha::read_into(self.ha);
            }
            self.expire();
            // Push-to-talk: the time-out, and anything that takes the TUNE
            // page or the link away.
            if let Some(at) = self.ptt {
                if at.elapsed() >= PTT_MAX {
                    self.ptt_stop("180 s time-out");
                } else if self.page != Page::Tune || !Self::ptt_allowed(&radio::snapshot()) {
                    self.ptt_stop("mode, page or link changed");
                } else if !radio::flex::PTT.load(core::sync::atomic::Ordering::Relaxed) && at.elapsed() > Duration::from_secs(1) {
                    self.ptt_stop("the link dropped it");
                }
            }
            self.tx_check();
            self.saver_tick();
            last = Instant::now();
            self.glide();
            // While push-to-talk is held, two frames a second at most: each
            // redraw stalls the Wi-Fi's sending for a while (measured
            // 2026-11-25: with the meters redrawing the screen many times a
            // second, only a tenth of the mic's packets got out).
            if self.ptt.is_some() || radio::flexaudio::dry() {
                if ptt_frame.elapsed() < Duration::from_millis(500) {
                    continue;
                }
                ptt_frame = Instant::now();
            }
            // Tuning only changes the top of the screen: redraw and send just
            // that unless something below it changed (or the dot pulses).
            let key = self.bottom_key();
            let full = key != bottom_key || connecting || self.page == Page::Ha || self.tx_on || radio::uber_active() || menu_shown;
            bottom_key = key;
            let a = Instant::now();
            let rows = self.draw(&mut fb, !full);
            menu_shown = self.menu != Menu::Off;
            let b = Instant::now();
            match rows {
                Some((y0, y1)) => panel.flush_rows(&fb, y0, y1),
                None if full => panel.flush(&fb),
                None => panel.flush_rows(&fb, 0, SCALE_ROWS),
            }
            draw_us += (b - a).as_micros();
            flush_us += b.elapsed().as_micros();
            self.ring();
            let want = self.backlight_pct();
            if want != lit {
                lit = want;
                panel.brightness(lit);
            }
            if self.sleeping {
                // Give the UberSDR slot / the Flex slice back first, so the
                // server and the radio free them now and not at their own
                // time-out (deep sleep just stops the Wi-Fi).
                radio::release(true);
                Timer::after(Duration::from_secs(3)).await;
                // Let the ring go dark, then the knob task sleeps the chip.
                Timer::after(Duration::from_millis(200)).await;
                panel.sleep_in();
                hw::SLEEP.signal(());
                loop {
                    Timer::after(Duration::from_secs(3600)).await;
                }
            }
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
        let mode = st.mode.and_then(|m| radio::modes().iter().position(|x| *x == m)).map(|i| i as u8 + 1).unwrap_or(0);
        let link = match st.link {
            Link::Up => 0u8,
            Link::Connecting => 1,
            Link::NoWifi => 2,
        };
        let (bp, bc) = crate::battery::get().map(|b| (b.percent, b.charging as u8)).unwrap_or((255, 0));
        mix(&[self.tx_on as u8, self.ptt.is_some() as u8, radio::mode_now(), page, self.step_idx as u8, (self.step_hz() / 10) as u8, st.volume, band, mode, link, bp, bc]);
        mix(st.label.as_bytes());
        mix(shared::ip().as_bytes());
        mix(&[rssi().unwrap_or(0) as u8, self.locked as u8, self.zoom_idx() as u8]);
        h
    }

    /// The tuning step in use now (AUTO's current size when on AUTO).
    fn step_hz(&self) -> u32 {
        match STEPS[self.step_idx] {
            0 => self.auto_hz,
            hz => hz,
        }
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
        let step = self.step_hz() as i64 * 16;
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

    /// The mic may key the radio: Flex TRX, link up, a voice mode (CW is
    /// the keyer's, digital modes the Mac's).
    fn ptt_allowed(st: &radio::RadioState) -> bool {
        radio::mode_now() == 3
            && st.link == Link::Up
            && matches!(st.mode, Some(radio::Mode::Lsb | radio::Mode::Usb | radio::Mode::Am | radio::Mode::Sam | radio::Mode::Fm))
    }

    /// Start transmitting: Flex TRX only, on the TUNE page, a hold on the
    /// frequency, with the radio link up, in a voice mode.
    fn ptt_start(&mut self, x: i32, y: i32) {
        let (zx, zy, zw, zh) = flex_view::TALK_ZONE;
        let ok = Self::ptt_allowed(&radio::snapshot())
            && self.menu == Menu::Off
            && self.page == Page::Tune
            && (zx..zx + zw).contains(&x)
            && (zy..zy + zh).contains(&y)
            // STOP is where TALK is: a second tap must not key again.
            && self.ptt_end.elapsed() > Duration::from_millis(800);
        if !ok || self.ptt.is_some() {
            return;
        }
        log::info!("ui: PTT on");
        hw::HAPTIC.signal(Buzz::Click);
        hw::PTT_HELD.store(true, core::sync::atomic::Ordering::Relaxed);
        crate::mic::TX.store(true, core::sync::atomic::Ordering::Relaxed);
        // The LP-700 and SPE feeds stay on while the mic goes out: the TX
        // screen shows their readings (Manoj 2026-12-02). They were paused
        // for the uplink before Opus; their acks are a few hundred bytes a
        // second against Opus's 32 kbit/s.
        radio::flex::PTT.store(true, core::sync::atomic::Ordering::Relaxed);
        let _ = CMDS.try_send(Cmd::Ptt);
        self.ptt = Some(Instant::now());
    }

    /// Stop transmitting (finger lifted, time-out, or anything unexpected).
    fn ptt_stop(&mut self, why: &str) {
        if self.ptt.take().is_none() {
            return;
        }
        log::info!("ui: PTT off ({why})");
        hw::HAPTIC.signal(Buzz::Click);
        radio::flex::PTT.store(false, core::sync::atomic::Ordering::Relaxed);
        let _ = CMDS.try_send(Cmd::Ptt);
        crate::mic::TX.store(false, core::sync::atomic::Ordering::Relaxed);
        hw::PTT_HELD.store(false, core::sync::atomic::Ordering::Relaxed);
        self.ptt_end = Instant::now();
    }

    fn on_event(&mut self, ev: Event) {
        if !matches!(ev, Event::Hold5s) && self.touch_wake() {
            log::info!("input only woke the screen: {ev:?}");
            // The first touch or turn only wakes the screen.
            hw::HAPTIC.signal(Buzz::Click);
            return;
        }
        // Disconnected (the menu's Disconnect): any turn or touch connects
        // again, and does nothing else.
        if radio::released() && !self.sleeping && matches!(ev, Event::Knob { .. } | Event::Tap { .. } | Event::LongPress { .. } | Event::Swipe { .. }) {
            hw::HAPTIC.signal(Buzz::Click);
            radio::release(false);
            self.u_full = true;
            return;
        }
        match ev {
            Event::Knob { dir, at } => {
                let gap = at.saturating_duration_since(self.last_detent);
                self.last_detent = at;
                hw::HAPTIC.signal(Buzz::Tick);
                self.knob(dir as i32, gap);
            }
            // Push-to-talk is the TALK button now (tap on, tap off): a
            // hold on the frequency keyed the radio by accident, twice.
            Event::HoldStart { .. } | Event::HoldEnd => {}
            Event::Tap { x, y } => {
                hw::HAPTIC.signal(Buzz::Click);
                log::info!("tap {x},{y}: uber {} menu {:?} tx {}", self.uber(), self.menu, self.tx_on);
                self.tap(x as i32, y as i32);
            }
            Event::LongPress { .. } if self.menu != Menu::Off => {}
            Event::LongPress { x, y } if self.uber() => {
                hw::HAPTIC.signal(Buzz::Click);
                self.uber_long(x as i32, y as i32);
            }
            Event::LongPress { y, .. } => {
                if self.page == Page::Ha && (y as i32) < HA_Y1 {
                    hw::HAPTIC.signal(Buzz::Click);
                    self.hui.long();
                }
            }
            Event::Swipe { dy } => {
                log::info!("swipe {dy}");
                if self.menu != Menu::Off {
                    self.menu_swipe(dy as i32);
                }
            }
            Event::Hold5s => {
                hw::HAPTIC.signal(Buzz::Click);
                log::info!("5 s hold: restarting into setup mode");
                shared::update_soon(|st| st.force_setup = true, true);
            }
        }
    }

    fn knob(&mut self, dir: i32, gap: Duration) {
        if self.menu != Menu::Off {
            self.menu_knob(dir);
            return;
        }
        if self.uber() {
            self.uber_knob(dir, gap);
            return;
        }
        let st = radio::snapshot();
        match self.page {
            Page::Tune => {
                if st.freq_hz == 0 || self.locked {
                    return;
                }
                let (step, count) = if STEPS[self.step_idx] == 0 {
                    // AUTO: up at once to the step the speed asks for, down
                    // one size a detent (one slow click mid-spin isn't a stop).
                    let ms = gap.as_millis();
                    // Rung 0 = 10 Hz, rung i + 1 = AUTO_LADDER[i].
                    let rung = |hz: u32| AUTO_LADDER.iter().position(|(_, h)| *h == hz).map_or(0, |i| i + 1);
                    let want = AUTO_LADDER.iter().rposition(|(lim, _)| ms < *lim).map_or(0, |i| i + 1);
                    let now = rung(self.auto_hz);
                    let next = if want >= now { want } else { now - 1 };
                    self.auto_hz = if next == 0 { 10 } else { AUTO_LADDER[next - 1].1 };
                    (self.auto_hz, 1)
                } else {
                    // A fixed step: spin faster, move further.
                    let mult = match gap.as_millis() {
                        0..=35 => 10,
                        36..=70 => 4,
                        _ => 1,
                    };
                    (STEPS[self.step_idx], mult)
                };
                if radio::uber_active() {
                    // UberSDR's page steps on its own grid; show what it reports.
                    let _ = uber::CMDS.try_send(UberCmd::Tune { step_hz: step, dir: dir as i8, count: count as u8 });
                    return;
                }
                let step = step * count;
                let f = st.freq_hz;
                let new = if dir > 0 { (f / step + 1) * step } else { f.div_ceil(step).saturating_sub(1) * step };
                let new = new.clamp(30_000, 54_000_000);
                radio::update(|s| s.local_freq(new));
                let _ = CMDS.try_send(Cmd::Tune(new));
            }
            Page::Zoom => {
                if !Self::zoom_ok() {
                    return;
                }
                let i = (self.zoom_idx() as i32 + dir).clamp(0, flex_view::SPANS.len() as i32 - 1) as usize;
                radio::flexaudio::PAN_WANT_SPAN.store(flex_view::SPANS[i], core::sync::atomic::Ordering::Relaxed);
                radio::flexaudio::PAN_WAKE.signal(());
                // Saved once the knob rests (not a flash write per click).
                self.zoom_save_at = Some(Instant::now() + ZOOM_SAVE);
                radio::CHANGED.signal(());
            }
            Page::Volume => {
                if radio::uber_active() {
                    let _ = uber::CMDS.try_send(UberCmd::Volume(dir as i8));
                    return;
                }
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
                if radio::uber_active() {
                    // The page picks where on the band to land.
                    let _ = uber::CMDS.try_send(UberCmd::Band(next));
                    return;
                }
                let hz = st.band_memory[next];
                radio::update(|s| s.local_freq(hz));
                let _ = CMDS.try_send(Cmd::Tune(hz));
            }
            Page::Mode => {
                let modes = radio::modes();
                let cur = st.mode.and_then(|m| modes.iter().position(|x| *x == m)).unwrap_or(0) as i32;
                let m = modes[(cur + dir).rem_euclid(modes.len() as i32) as usize];
                radio::update_active(|s| s.mode = Some(m));
                if radio::uber_active() {
                    let _ = uber::CMDS.try_send(UberCmd::Mode(m));
                } else {
                    let _ = CMDS.try_send(Cmd::Mode(m));
                }
            }
            Page::Ha => {
                let mult = match gap.as_millis() {
                    0..=35 => 10,
                    36..=70 => 4,
                    _ => 1,
                };
                let a = self.hui.knob(&self.ha, dir, mult);
                self.send(a);
            }
        }
    }

    fn tap(&mut self, x: i32, y: i32) {
        if self.menu != Menu::Off {
            self.menu_tap(x, y);
            return;
        }
        if self.uber() {
            self.uber_tap(x, y);
            return;
        }
        // Our own transmission: any tap above the page bar ends it (STOP
        // is the mark, the whole screen the target).
        if let Some(at) = self.ptt
            && y < BAR_Y
        {
            // (Not the bounce of the tap that started it.)
            if at.elapsed() > Duration::from_millis(400) {
                self.ptt_stop("tap");
            }
            return;
        }
        // The dial lock (TUNE page).
        let (zx, zy, zw, zh) = flex_view::LOCK_ZONE;
        if !self.tx_on && self.page == Page::Tune && (zx..zx + zw).contains(&x) && (zy..zy + zh).contains(&y) {
            self.locked = !self.locked;
            log::info!("ui: dial {}", if self.locked { "locked" } else { "unlocked" });
            return;
        }
        // TALK (Flex TRX, TUNE page, a voice mode).
        if !self.tx_on {
            self.ptt_start(x, y);
            if self.ptt.is_some() {
                return;
            }
        }
        // While transmitting, taps above the page bar do nothing (the TX
        // screen covers what they would hit).
        if self.tx_on && y < BAR_Y {
            return;
        }
        if (BAR_Y..BAR_Y + BAR_H as i32).contains(&y) {
            for (i, (p, _)) in PAGES.iter().enumerate() {
                let x0 = BTN_X0 + i as i32 * BTN_PITCH;
                // The site build's HA pill is greyed and does nothing.
                if (x0..x0 + BTN_W as i32).contains(&x) && !(crate::SITE && *p == Page::Ha) {
                    if *p == Page::Ha && self.page == Page::Ha {
                        // HA again: the next HA page.
                        self.hui.turn_page(&self.ha, 1);
                    }
                    self.page = *p;
                    self.hui.reset();
                }
            }
            ha::VISIBLE.store(self.page == Page::Ha, core::sync::atomic::Ordering::Relaxed);
            if self.page == Page::Ha {
                // Read HA now rather than at the end of the slow poll.
                ha::WAKE.signal(());
            }
        } else if (BAR_Y + BAR_H as i32..360).contains(&y) && !self.tx_on {
            // The link line (with its cog): the menu, whose first row
            // switches to UberSDR.
            self.menu_open();
        } else if self.page == Page::Ha && y < HA_Y1 {
            let a = self.hui.tap(&self.ha, x, y);
            self.send(a);
        } else if self.tap_tune_ok(y) {
            self.tap_tune(x);
        } else if self.freq_zone().contains(&y) && self.page == Page::Tune && !self.locked {
            self.step_idx = (self.step_idx + 1) % STEPS.len();
        }
    }

    /// Tap to tune (Manoj 2026-12-01): Flex TRX with the panadapter behind
    /// the screen, any page but HA, not locked or transmitting. The zone is
    /// the band under the frequency, from the scale to the step note: taps
    /// there did nothing before (TALK and the lock are checked first).
    fn tap_tune_ok(&self, y: i32) -> bool {
        TAP_TUNE_Y.contains(&y)
            && self.page != Page::Ha
            && !self.locked
            && !self.tx_on
            && self.pan_fresh()
            && self.wf.bg() != uber_view::Bg::Off
    }

    /// Tune to the frequency under `x`: the picture spans the panadapter's
    /// width across the screen, centred on its centre. Rounded to 10 Hz on
    /// the narrow spans, 100 Hz from 48 kHz up (a pixel is ~130 Hz there).
    fn tap_tune(&mut self, x: i32) {
        // The picture's own mapping, so the tap lands where it shows.
        let Some(hz) = self.wf.hz_of(x) else { return };
        let span = radio::flexaudio::PAN_SPAN.load(core::sync::atomic::Ordering::Relaxed) as i64;
        let grid = if span >= 48_000 { 100 } else { 10 };
        let new = (((hz + grid / 2) / grid) * grid).clamp(30_000, 54_000_000) as u32;
        log::info!("ui: tap {x} -> {new} Hz");
        hw::HAPTIC.signal(Buzz::Click);
        radio::update(|s| s.local_freq(new));
        let _ = CMDS.try_send(Cmd::Tune(new));
    }

    /// Draw the frame. `top_only` redraws just the rows above SCALE_ROWS
    /// (scale, pills, frequency), for frames where nothing below changed.
    /// Show or drop the TX screen; keep its scale for the transmission.
    fn tx_check(&mut self) {
        let m = meters::snapshot();
        // On the Flex link the radio says TX / RX itself: follow it alone,
        // so the screen drops the moment the radio unkeys. Elsewhere (TCI,
        // UberSDR) the meters decide, with a short hold.
        use core::sync::atomic::Ordering::Relaxed;
        let on = if radio::flex::TX_KNOWN.load(Relaxed) { radio::flex::ON_AIR.load(Relaxed) } else { meters::transmitting(&m) };
        if on != self.tx_on {
            log::info!("ui: TX screen {}", if on { "on" } else { "off" });
            if on {
                log::info!("ui: TX meter {}", meters::power(&m).map(|p| p.src.name()).unwrap_or("none"));
            }
        }
        self.tx_on = on;
        // Peak hold: up at once, down to the present peak after PK_HOLD.
        // From whichever meter the TX screen shows (LP-700, SPE, radio).
        let pw = meters::power(&m);
        let (p_avg, p_peak) = pw.map(|p| (p.avg, p.peak)).unwrap_or((0.0, 0.0));
        if self.pk_src != pw.map(|p| p.src) {
            // Another source: its own scale and hold.
            if on {
                log::info!("ui: TX meter {}", pw.map(|p| p.src.name()).unwrap_or("none"));
            }
            self.pk_src = pw.map(|p| p.src);
            self.pk_hold = 0.0;
        }
        if p_peak >= self.pk_hold || self.pk_at.elapsed() > PK_HOLD {
            self.pk_hold = p_peak;
            self.pk_at = Instant::now();
        }
        // The arc's full scale ranges by itself, as the LP-700 and the SPE
        // do (Manoj 2026-11-26): up at once when the held peak needs it,
        // down when 3 s of transmitting fit a smaller range. It stays
        // between transmissions.
        if on {
            let want = tx_view::scale_for(self.pk_hold.max(p_avg));
            if want > self.tx_scale {
                self.tx_scale = want;
                self.scale_low = None;
            } else if want < self.tx_scale {
                if self.scale_low.get_or_insert(Instant::now()).elapsed() > Duration::from_secs(3) {
                    self.tx_scale = want;
                    self.scale_low = None;
                }
            } else {
                self.scale_low = None;
            }
        }

    }

    /// The TX screen's data from the meter and amp links.
    fn tx_data(&self, st: &radio::RadioState) -> tx_view::Tx {
        let m = meters::snapshot();
        let mut band: String<8> = String::new();
        if meters::spe_live(&m) && !m.band.is_empty() {
            let _ = band.push_str(&m.band);
        } else if let Some(b) = band_of(st.freq_hz) {
            let _ = band.push_str(BANDS[b].name);
        }
        tx_view::Tx {
            lp: meters::power(&m).map(|p| tx_view::Lp {
                src: p.src.name(),
                avg: p.avg,
                peak: p.peak,
                hold: self.pk_hold.max(p.peak),
                swr: p.swr,
                scale: self.tx_scale.max(10.0),
                // The alarm is the LP-700's own; the SPE's shows in the bar.
                alarm: if p.src == meters::Source::Lp700 { m.alarm.clone() } else { String::new() },
            }),
            spe: meters::spe_live(&m).then(|| tx_view::Spe { oper: m.oper, out: m.out, temp: m.temp, level: m.level.clone(), warn: m.warn.clone(), err: m.spe_err }),
            band,
            lp_off: !meters::LP_ON.load(core::sync::atomic::Ordering::Relaxed),
        }
    }

    /// Draw a frame. `Some(rows)` = send just those rows (the UberSDR
    /// screen decides itself); `None` = the caller's choice.
    fn draw(&mut self, fb: &mut Frame, top_only: bool) -> Option<(usize, usize)> {
        let st = radio::snapshot();
        // The last frame was Flex TRX's picture layout, whole (see below).
        let bg_ok = core::mem::take(&mut self.bg_ok);
        // The receiver in use was not reached: show the others.
        self.receivers_offer();
        if self.menu != Menu::Off && self.tx_on {
            self.menu_close();
        }
        if self.menu != Menu::Off {
            // Over the Flex and UberSDR screens alike.
            return Some(self.draw_menu(fb));
        }
        if radio::released() {
            self.u_full = true;
            uber_view::released(
                fb,
                match radio::mode_now() {
                    3 => "The Flex slice is free",
                    4 => "The OpenWebRX slot is free",
                    _ => "The UberSDR slot is free",
                },
            );
            return Some((0, 360));
        }
        if let Some(at) = self.ptt {
            // The dial's own push-to-talk: the mic screen, no meter data.
            use core::sync::atomic::Ordering::Relaxed;
            self.u_full = true;
            let _ = fb.clear(BG);
            let mut t = tx_view::MicTx {
                freq_hz: st.freq_hz,
                rms: crate::mic::RMS.load(Relaxed) as f32 / 10.0,
                peak: crate::mic::PEAK.load(Relaxed) as f32 / 10.0,
                secs: at.elapsed().as_secs() as u32,
                max_secs: PTT_MAX.as_secs() as u32,
                sent_pct: Some(radio::flexaudio::SENT_PCT.load(Relaxed)).filter(|p| *p <= 100),
                power: self.tx_data(&st).lp,
                ..Default::default()
            };
            let _ = t.band.push_str(band_of(st.freq_hz).map(|b| BANDS[b].name).unwrap_or(""));
            let _ = t.mode.push_str(st.mode.map(|m| m.flex_name()).unwrap_or(""));
            tx_view::draw_mic(fb, &t);
            self.draw_bottom(fb, &st);
            return Some((0, 360));
        }
        if self.tx_on {
            // Over every page while transmitting; the page bar stays.
            self.u_full = true;
            let _ = fb.clear(BG);
            tx_view::draw(fb, &self.tx_data(&st));
            self.draw_bottom(fb, &st);
            return None;
        }
        if radio::uber_active() {
            return Some(self.draw_uber(fb));
        }
        self.u_full = true;
        // Flex TRX: the panadapter behind the whole screen, as the UberSDR
        // screen has it (his Background setting; Off = the small strip on
        // the TUNE page instead).
        let fresh = self.pan_fresh();
        let behind = fresh && self.page != Page::Ha && self.wf.bg() != uber_view::Bg::Off;
        let pan = fresh && !behind && self.page == Page::Tune;
        if behind && top_only && bg_ok && radio::flexaudio::PAN.lock(|d| d.borrow().seq) == self.pan_seq {
            // Only the frequency changed (a knob click between two
            // panadapter frames): put the picture back under its rows and
            // draw it again. A whole frame is 38 ms of drawing and made
            // tuning lag (Manoj, 2026-11-26: "lagging a lot").
            use core::sync::atomic::Ordering::Relaxed;
            const ROWS: (usize, usize) = (60, 114);
            uber_view::picture(
                &mut Clip { s: fb, y0: ROWS.0 as i32, y1: ROWS.1 as i32 },
                &mut self.wf,
                true,
                st.freq_hz,
                radio::flexaudio::FILTER_LO.load(Relaxed),
                radio::flexaudio::FILTER_HI.load(Relaxed),
            );
            let band = band_of(st.freq_hz).map(|b| BANDS[b].name).unwrap_or("--");
            let mode = st.mode.map(|m| m.flex_name()).unwrap_or("---");
            flex_view::top_bg(fb, &flex_view::Top { freq_hz: st.freq_hz, disp_x16: self.disp_x16, step_hz: self.step_hz(), band, mode });
            self.bg_ok = true;
            return Some(ROWS);
        }
        if behind {
            use core::sync::atomic::Ordering::Relaxed;
            self.feed_pan();
            uber_view::picture(
                fb,
                &mut self.wf,
                true,
                st.freq_hz,
                radio::flexaudio::FILTER_LO.load(Relaxed),
                radio::flexaudio::FILTER_HI.load(Relaxed),
            );
        } else if top_only && self.page != Page::Ha {
            let rows = if pan { PAN_END } else { SCALE_ROWS };
            let _ = fb.fill_solid(&Rectangle::new(Point::zero(), Size::new(360, rows as u32)), BG);
        } else {
            let _ = fb.clear(BG);
        }

        if self.page == Page::Ha {
            ha_view::draw(fb, &self.ha, &self.hui);
            self.draw_bottom(fb, &st);
            return None;
        }

        // Scale, band and mode pills, frequency.
        let band = band_of(st.freq_hz).map(|b| BANDS[b].name).unwrap_or("--");
        let mode = st.mode.map(|m| m.flex_name()).unwrap_or("---");
        let top = flex_view::Top { freq_hz: st.freq_hz, disp_x16: self.disp_x16, step_hz: self.step_hz(), band, mode };
        if behind {
            flex_view::top_bg(fb, &top);
            if self.page == Page::Tune {
                let l = self.step_label();
                flex_view::notes_bg(fb, &l, Self::ptt_allowed(&st), self.locked);
            } else {
                flex_view::control_plate(fb);
            }
        } else {
            flex_view::top(fb, &top);
        }

        if pan {
            self.draw_pan(fb, &st);
            if Self::ptt_allowed(&st) {
                flex_view::talk_button(fb, false);
            }
            flex_view::lock_button(fb, self.locked);
            if top_only {
                return Some((0, PAN_END));
            }
            self.draw_bottom(fb, &st);
            return None;
        }
        if top_only && !behind {
            return None;
        }

        // The page's own control, between the frequency and the page bar.
        match self.page {
            Page::Tune if behind => {}
            Page::Tune => {
                let l = self.step_label();
                let (t, c) = if self.locked { ("LOCKED", P_SKY) } else { (l.as_str(), MUTED) };
                if Self::ptt_allowed(&st) {
                    // Flex TRX, a voice mode: the TALK button, the step over it.
                    text(fb, &F_SMALL, t, 180, 212, c);
                    flex_view::talk_button(fb, false);
                } else {
                    text(fb, &F_SMALL, t, 180, 236, c);
                }
                flex_view::lock_button(fb, self.locked);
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
            Page::Zoom if Self::zoom_ok() => {
                // A row, not a ring: the narrowest and widest spans stop.
                let c = self.zoom_idx() as i32;
                let n = flex_view::SPANS.len() as i32;
                if c > 0 {
                    text(fb, &F_SMALL, flex_view::SPAN_NAMES[c as usize - 1], 92, 244, DIM);
                }
                if c + 1 < n {
                    text(fb, &F_SMALL, flex_view::SPAN_NAMES[c as usize + 1], 268, 244, DIM);
                }
                text(fb, &F_PAGE, flex_view::SPAN_NAMES[c as usize], 180, 246, FG);
            }
            Page::Zoom => {
                text(fb, &F_SMALL, "zoom: Flex TRX only", 180, 236, MUTED);
            }
            Page::Band => {
                let cur = band_of(st.freq_hz);
                carousel(fb, cur.map(|i| i as i32), BANDS.len() as i32, |i| BANDS[i as usize].name);
            }
            Page::Mode => {
                let modes = radio::modes();
                let cur = st.mode.and_then(|m| modes.iter().position(|x| *x == m));
                carousel(fb, cur.map(|i| i as i32), modes.len() as i32, |i| modes[i as usize].flex_name());
            }
            Page::Ha => {}
        }
        self.draw_bottom(fb, &st);
        self.bg_ok = behind;
        if behind { Some((0, 360)) } else { None }
    }

    /// ZOOM works where the dial has its own panadapter: Flex TRX.
    fn zoom_ok() -> bool {
        radio::mode_now() == 3
    }

    /// Where the asked-for span is in [`flex_view::SPANS`].
    fn zoom_idx(&self) -> usize {
        let want = radio::flexaudio::PAN_WANT_SPAN.load(core::sync::atomic::Ordering::Relaxed);
        flex_view::SPANS.iter().position(|s| *s == want).unwrap_or(flex_view::SPAN_DEFAULT)
    }

    /// "step AUTO 10 Hz" / "step 1 kHz".
    fn step_label(&self) -> String<24> {
        let mut l: String<24> = String::new();
        if STEPS[self.step_idx] == 0 {
            let _ = write!(l, "step AUTO {}", step_name(self.auto_hz));
        } else {
            let _ = write!(l, "step {}", step_name(STEPS[self.step_idx]));
        }
        l
    }

    /// Where a tap changes the step: the frequency.
    fn freq_zone(&self) -> core::ops::Range<i32> {
        if self.pan_fresh() && self.wf.bg() != uber_view::Bg::Off {
            flex_view::BG_FREQ_Y0..flex_view::BG_FREQ_Y1
        } else {
            FREQ_Y0..FREQ_Y1
        }
    }

    /// New panadapter frames go into the background picture: the radio's
    /// y pixels back to dBm, one line per frame.
    fn feed_pan(&mut self) {
        use core::sync::atomic::Ordering::Relaxed;
        let (n, seq) = radio::flexaudio::PAN.lock(|d| {
            let d = d.borrow();
            if d.seq != self.pan_seq {
                self.pan[..d.n].copy_from_slice(&d.bins[..d.n]);
            }
            (d.n, d.seq)
        });
        let span = radio::flexaudio::PAN_SPAN.load(Relaxed);
        if seq == self.pan_seq || n == 0 || span == 0 {
            return;
        }
        self.pan_seq = seq;
        let (lo, hi) = (radio::flexaudio::PAN_MIN.load(Relaxed) as f32, radio::flexaudio::PAN_MAX.load(Relaxed) as f32);
        let (lo, hi) = if hi > lo { (lo, hi) } else { (-125.0, -40.0) };
        let k = (hi - lo) / flex_view::PAN_LEVELS as f32;
        let mut pts = [0f32; flex_view::PAN_W];
        for (o, &b) in pts.iter_mut().zip(&self.pan[..n]) {
            *o = hi - b as f32 * k;
        }
        self.wf.line(&pts[..n], radio::flexaudio::PAN_CENTER.load(Relaxed), span);
    }

    /// Flex TRX has a panadapter frame less than 2 s old.
    fn pan_fresh(&self) -> bool {
        use core::sync::atomic::Ordering::Relaxed;
        let at = radio::flexaudio::PAN_AT.load(Relaxed);
        radio::mode_now() == 3
            && at != 0
            && (Instant::now().as_millis() as u32).wrapping_sub(at) < 2_000
            && radio::flexaudio::PAN_SPAN.load(Relaxed) != 0
    }

    /// The TUNE page's panadapter strip (Flex TRX), with the step and the
    /// push-to-talk hint in its top corners.
    fn draw_pan(&mut self, fb: &mut Frame, st: &radio::RadioState) {
        use core::sync::atomic::Ordering::Relaxed;
        let n = radio::flexaudio::PAN.lock(|d| {
            let d = d.borrow();
            self.pan[..d.n].copy_from_slice(&d.bins[..d.n]);
            d.n
        });
        let l = self.step_label();
        let (right, rc) = ("", MUTED);
        flex_view::pan(
            fb,
            &flex_view::Pan {
                bins: &self.pan[..n],
                center_hz: radio::flexaudio::PAN_CENTER.load(Relaxed),
                span_hz: radio::flexaudio::PAN_SPAN.load(Relaxed),
                freq_hz: st.freq_hz,
                filter: (radio::flexaudio::FILTER_LO.load(Relaxed), radio::flexaudio::FILTER_HI.load(Relaxed)),
                left: &l,
                right,
                right_colour: rc,
            },
        );
    }

    /// Page bar, link status and battery/IP line: identical on every page.
    fn draw_bottom(&self, fb: &mut Frame, st: &radio::RadioState) {
        let page = PAGES.iter().position(|(p, _)| *p == self.page).unwrap_or(0);
        // Say which receiver the knob drives: "UberSDR: <its name>", violet,
        // while UberSDR is in use; the Flex / TCI labels name their link.
        let mut ub: heapless::String<40> = heapless::String::new();
        if radio::uber_active() {
            let _ = ub.push_str("UberSDR: ");
            let _ = ub.push_str(if st.label.is_empty() || st.label == "UberSDR" { "connected" } else { &st.label });
            let ub = fit(&F_SMALL, &ub, 230);
            let bat = crate::battery::get().map(|b| Bat { percent: b.percent, charging: b.charging });
            let ip = shared::ip();
            ha_view::bottom_with(fb, page, Self::zoom_ok(), !crate::SITE, P_VIOLET, &ub, bat, ip.as_str(), rssi());
            return;
        }
        let (dot, label): (Rgb565, &str) = match st.link {
            Link::Up => (ACCENT, if st.label.is_empty() { "Connected" } else { &st.label }),
            Link::Connecting => (pulse(P_SKY), if st.label.is_empty() { "Connecting" } else { &st.label }),
            Link::NoWifi => (BAD, "No Wi-Fi"),
        };
        let bat = crate::battery::get().map(|b| Bat { percent: b.percent, charging: b.charging });
        let ip = shared::ip();
        ha_view::bottom_with(fb, page, Self::zoom_ok(), !crate::SITE, dot, label, bat, ip.as_str(), rssi());
        if !self.tx_on {
            ha_view::menu_cog(fb);
        }
    }

    /// The ring while transmitting. The dial's own push-to-talk: all red.
    /// Otherwise the peak-hold power round the ring in the TX arc's colours
    /// (cyan to red, on the same auto-ranged scale), and all red when the
    /// LP-700 alarms, the SWR reaches 2.0 or the SPE reports an error.
    fn tx_ring(&self) -> [RGB8; RING_LEDS] {
        let red = RGB8::new(255, 0, 0);
        if self.ptt.is_some() {
            return [red; RING_LEDS];
        }
        let m = meters::snapshot();
        let pw = meters::power(&m);
        let lp_alarm = meters::lp_live(&m) && !m.alarm.is_empty();
        if lp_alarm || pw.is_some_and(|p| p.swr >= 2.0) || (meters::spe_live(&m) && m.spe_err) {
            return [red; RING_LEDS];
        }
        let mut leds = [RGB8::new(10, 14, 28); RING_LEDS];
        let Some(p) = pw else {
            // No meter: a dim red ring says TX without a power reading.
            return [RGB8::new(90, 0, 0); RING_LEDS];
        };
        let f = (self.pk_hold.max(p.peak) / self.tx_scale.max(10.0)).clamp(0.0, 1.0);
        let n = libm::ceilf(f * RING_LEDS as f32) as usize;
        for (i, l) in leds.iter_mut().enumerate().take(n) {
            let c = tx_view::ramp(i as f32 / (RING_LEDS - 1) as f32);
            // Rgb565 to 8-bit channels.
            *l = RGB8::new(c.r() << 3 | c.r() >> 2, c.g() << 2 | c.g() >> 4, c.b() << 3 | c.b() >> 2);
        }
        leds
    }

    fn ring(&mut self) {
        if !self.led_ring || self.dark() {
            RING.signal([RGB8::default(); RING_LEDS]);
            return;
        }
        if self.tx_on || self.ptt.is_some() {
            RING.signal(self.tx_ring());
            return;
        }
        if radio::uber_active() {
            RING.signal(self.uber_ring());
            return;
        }
        let st = radio::snapshot();
        // Levels out of 255. madpsy's 40 was barely visible on Manoj's board
        // (the ring sits behind the knob's diffuser), so the lit LEDs run near
        // full and the idle track at about 10 %.
        let track = RGB8::new(10, 14, 28);
        let mut leds = [track; RING_LEDS];
        if self.page == Page::Ha {
            let h = &self.ha;
            if matches!(h.link, HaLink::BadToken | HaLink::NotAdmin | HaLink::Down) {
                leds = [RGB8::new(60, 0, 0); RING_LEDS];
            } else if self.hui.prompt.is_some() {
                leds = [RGB8::new(120, 70, 0); RING_LEDS];
            } else if let Some(o) = &self.hui.open {
                if h.find(&o.id).is_some_and(|e| e.is_compass()) {
                    // Target amber, heading teal, round the ring like the rose.
                    let at = |deg: i32| (deg.rem_euclid(360) as usize * RING_LEDS / 360) % RING_LEDS;
                    leds[at(o.value)] = RGB8::new(255, 140, 0);
                    if let Some(hd) = ha_view::heading_of(h, self.hui.page).and_then(|e| e.value()) {
                        leds[at(hd)] = RGB8::new(0, 200, 160);
                    }
                } else {
                    // Brightness as a warm bar round the ring.
                    let n = (o.value as usize * RING_LEDS).div_ceil(100);
                    for l in leds.iter_mut().take(n) {
                        *l = RGB8::new(255, 150, 50);
                    }
                }
            } else {
                // One LED per row: lit when on, the selected one brighter.
                let rows = ha_view::rows(h, self.hui.page);
                for (i, &ix) in rows.iter().enumerate().take(RING_LEDS) {
                    let e = &h.entities[ix as usize];
                    leds[i] = match (e.is_on(), i == self.hui.sel) {
                        (true, true) => RGB8::new(255, 170, 40),
                        (true, false) => RGB8::new(120, 70, 0),
                        (false, true) => RGB8::new(60, 90, 200),
                        (false, false) => RGB8::new(20, 24, 40),
                    };
                }
            }
        } else if st.link != Link::Up {
            leds = [RGB8::new(60, 0, 0); RING_LEDS];
        } else {
            match self.page {
                Page::Tune => {
                    // A bright dot with dim neighbours that walks round as you tune.
                    let pos = ((self.disp_x16 / 16) as u64 / self.step_hz() as u64) as usize % RING_LEDS;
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
                Page::Zoom => {
                    let n = flex_view::SPANS.len();
                    leds[self.zoom_idx() * (RING_LEDS - 1) / (n - 1)] = RGB8::new(90, 100, 255);
                }
                Page::Band => {
                    if let Some(b) = band_of(st.freq_hz) {
                        leds[b % RING_LEDS] = RGB8::new(255, 140, 0);
                    }
                }
                Page::Mode => {
                    if let Some(i) = st.mode.and_then(|m| radio::modes().iter().position(|x| *x == m)) {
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
        500 => "500 Hz",
        1_000 => "1 kHz",
        _ => "10 kHz",
    }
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

/// The Wi-Fi signal at the dial, dBm (the Wi-Fi task reads it every 2 s).
fn rssi() -> Option<i32> {
    Some(radio::flexaudio::RSSI.load(core::sync::atomic::Ordering::Relaxed)).filter(|r| *r != 0)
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
    text(&mut fb, &F_MID, &crate::name::ap_ssid(), 180, 156, FG);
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

// ---- the UberSDR screen (madpsy's Controller screen) ----------------------
//
// Layout and drawing are in view/src/uber_view.rs. Here: feeding it, and what
// the knob and taps send to the page (his touch targets and input codes). The
// dial never changes UberSDR's values itself; it shows what the page reports.

impl Ui {
    /// Draw the UberSDR screen; returns the rows to send to the panel.
    ///
    /// The whole screen costs ~45 ms (the frame is in PSRAM), so only what
    /// changed is redrawn: a knob turn redraws just the frequency rows; the
    /// meter on the rim follows at up to 10 Hz with the other changes, and a
    /// band redraw uses the rim as last fully drawn, so it never tears.
    fn draw_uber(&mut self, fb: &mut Frame) -> (usize, usize) {
        // Lines in: the average gap between them (ms, eased).
        let mut got = 0u32;
        while let Ok(l) = uber::LINES.try_receive() {
            if self.u_q.is_full() {
                self.u_q.pop_front();
            }
            let _ = self.u_q.push_back(l);
            got += 1;
        }
        if got > 0 {
            let gap = (self.u_rx_at.elapsed().as_millis() as u32 / got).clamp(40, 1000);
            self.u_gap_ms = (self.u_gap_ms * 7 + gap) / 8;
            self.u_rx_at = Instant::now();
        }
        // Lines out: one at a time, a little faster than they come so the
        // queue stays short; all at once if it has piled up (a view change).
        let mut lines = 0;
        let now = Instant::now();
        if !self.u_q.is_empty() && now >= self.u_due {
            let catch_up = self.u_q.len() > 3;
            while let Some(l) = self.u_q.pop_front() {
                let pts = l.pts.map(|b| b as f32 / 2.0 - 160.0);
                self.wf.line(&pts, l.center, l.span);
                lines += 1;
                if !catch_up || self.u_q.len() <= 1 {
                    break;
                }
            }
            self.u_due = now + Duration::from_millis((self.u_gap_ms * 9 / 10) as u64);
        }
        let mut st = uber::state();
        // A knob turn shows at once; the page's report takes over once it
        // has caught up, or a moment after the knob stops.
        if let Some((f, at)) = self.u_pred {
            if st.freq == f || at.elapsed() > U_PRED_HOLD || !st.connected {
                self.u_pred = None;
            } else {
                st.freq = f;
            }
        }
        // Rim meter: instant attack, eased fall (his 0.12 a pass).
        let target = st.snr.unwrap_or(-5.0);
        self.uui.meter = if target > self.uui.meter { target } else { self.uui.meter + (target - self.uui.meter) * 0.12 };
        if self.uui.accel > 1 && self.last_detent.elapsed() > U_ACCEL_IDLE {
            self.uui.accel = 1;
        }
        self.uui.battery = crate::battery::get().map(|b| (b.percent, b.charging));
        self.uui.rssi = rssi();

        // What changed: the frequency rows, the meter, or anything else.
        let band = (st.freq, self.uui.accel);
        // The marker and passband run down the whole picture: a step that
        // moves them by a pixel needs the whole screen.
        let f = st.freq as i64;
        let marks = (self.wf.x_of(f), self.wf.x_of(f + st.bw_lo as i64), self.wf.x_of(f + st.bw_hi as i64));
        let rest = {
            let (mut s, mut u) = (st.clone(), self.uui.clone());
            (s.freq, s.snr, s.dbfs, u.accel, u.meter) = (0, None, None, 0, 0.0);
            fingerprint(&s, &u, marks)
        };
        let meter_moved = (self.uui.meter - self.u_shown.meter).abs() > 0.05;
        // The centre readout follows at up to 5 redraws a second.
        let ro = uber_view::readout(&st, self.uui.readout).map(|r| r.0);
        let ro_moved = ro != self.u_ro;
        let full = self.u_full
            || lines > 0
            || rest != self.u_rest
            || (meter_moved && self.u_full_at.elapsed() >= Duration::from_millis(100))
            || (ro_moved && self.u_full_at.elapsed() >= Duration::from_millis(200));
        self.u_full = false;
        if full {
            uber_view::draw(fb, &st, &self.uui, Some(&mut self.wf));
            (self.u_band, self.u_rest, self.u_shown, self.u_full_at) = (band, rest, self.uui.clone(), Instant::now());
            self.u_ro = ro;
            return (0, 360);
        }
        if band != self.u_band {
            self.u_band = band;
            let (y0, y1) = uber_view::FREQ_ROWS;
            // The rim as last drawn in full; the rest as now.
            let ui = UberUi { meter: self.u_shown.meter, ..self.uui.clone() };
            uber_view::draw(&mut Clip { s: fb, y0, y1 }, &st, &ui, Some(&mut self.wf));
            return (y0 as usize, y1 as usize);
        }
        (0, 0)
    }

    fn uber_knob(&mut self, dir: i32, gap: Duration) {
        let st = uber::state();
        if !st.connected || (self.uui.page == UPage::Tune && st.locked) {
            return;
        }
        if self.uui.page != UPage::Tune {
            self.digit_exit(&st);
            uber::input(self.uui.page.code(), dir as i8);
            return;
        }
        if self.uui.digit.is_some() {
            uber::input(1, (dir * self.digit_mult).clamp(-127, 127) as i8);
            return;
        }
        let ms = gap.as_millis();
        self.uui.accel = if ms < 35 {
            4
        } else if ms < 70 {
            2
        } else {
            1
        };
        let n = dir * self.uui.accel as i32;
        uber::input(1, n as i8);
        // Predict what the page will do: its step per detent, on its grid.
        if st.valid && st.step > 0 {
            let base = self.u_pred.filter(|p| p.1.elapsed() < U_PRED_HOLD).map(|p| p.0).unwrap_or(st.freq) as i64;
            let step = st.step as i64;
            let f = (base + n as i64 * step + step / 2).div_euclid(step) * step;
            let f = f.clamp(st.min_hz as i64, st.max_hz as i64) as u32;
            self.u_pred = Some((f, Instant::now()));
        }
    }

    /// Leave digit tuning: give the page its old step back.
    fn digit_exit(&mut self, _st: &dial_view::uber_view::UberState) {
        if self.uui.digit.take().is_some()
            && let Some(prev) = self.digit_prev.take()
            && let Some(i) = U_STEPS.iter().position(|s| *s == prev)
        {
            uber::input(64 + i as u8, 1);
        }
        self.digit_mult = 1;
    }

    /// The frequency label's box and the digit place under x, if any.
    fn digit_at(st: &dial_view::uber_view::UberState, x: i32, y: i32) -> Option<Option<u8>> {
        let mut f: heapless::String<16> = heapless::String::new();
        let _ = write!(f, "{}.{:03}.{:03}", st.freq / 1_000_000, st.freq / 1000 % 1000, st.freq % 1000);
        let w = M40.width(&f);
        let fx = 180 - w / 2;
        if !(fx - 8..fx + w + 8).contains(&x) || !(42..102).contains(&y) {
            return None;
        }
        // The character under x (clamped); a dot picks the digit after it.
        let n = f.len();
        let mut i = (0..n).find(|&i| x < fx + M40.width(&f[..i + 1])).unwrap_or(n - 1);
        if f.as_bytes()[i] == b'.' {
            i += 1;
        }
        let place = f[i + 1..].bytes().filter(|b| b.is_ascii_digit()).count();
        Some(Some(place as u8))
    }

    fn uber_tap(&mut self, x: i32, y: i32) {
        let st = uber::state();
        let live = st.connected && st.valid;
        let inr = |x0: i32, y0: i32, w: i32, h: i32| (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y);

        // Digit tuning: a tap on the number lights that digit; any other tap
        // only puts it out.
        if live && let Some(Some(place)) = Self::digit_at(&st, x, y) {
            if self.uui.digit == Some(place) {
                self.digit_exit(&st);
                return;
            }
            if self.uui.digit.is_none() {
                self.digit_prev = Some(st.step);
            }
            let want = 10u32.saturating_pow(place as u32);
            let idx = U_STEPS.iter().rposition(|s| *s <= want && s.is_pow10()).unwrap_or(0);
            self.digit_mult = (want / U_STEPS[idx]).max(1) as i32;
            self.uui.digit = Some(place);
            self.uui.page = UPage::Tune;
            uber::input(64 + idx as u8, 1);
            return;
        }
        if self.uui.digit.is_some() {
            self.digit_exit(&st);
            return;
        }

        // Chip: next page; cog: back to the radio (the link line there
        // comes back here).
        // (Generous boxes: fingers land lower than the icons, 2026-11-25.)
        if inr(96, 300, 124, 60) {
            let i = UPage::CYCLE.iter().position(|p| *p == self.uui.page).unwrap_or(0);
            self.uui.page = UPage::CYCLE[(i + 1) % UPage::CYCLE.len()];
            return;
        }
        if inr(222, 300, 70, 60) {
            self.menu_open();
            return;
        }
        if !live {
            return;
        }
        for (i, p) in UPage::ROW.iter().enumerate() {
            if inr(32 + i as i32 * 50, 212, 46, 40) {
                self.uui.page = *p;
                return;
            }
        }
        if inr(43, 268, 70, 30) {
            uber::input(16, 1); // mode tap
        } else if inr(247, 268, 70, 30) {
            uber::input(20, 1); // mute
        } else if inr(124, 263, 40, 40) {
            uber::input(80, 1); // tuning lock
        } else if inr(196, 263, 40, 40) {
            uber::input(22, 1); // centre on tuned
        } else if (112..208).contains(&y) {
            // Tap on the picture: tune there.
            uber::input(98, libm::roundf((x - 180) as f32 * 256.0 / 360.0).clamp(-127.0, 127.0) as i8);
        }
    }

    fn uber_long(&mut self, x: i32, y: i32) {
        let st = uber::state();
        if !(st.connected && st.valid) {
            return;
        }
        let inr = |x0: i32, y0: i32, w: i32, h: i32| (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y);
        if Self::digit_at(&st, x, y).is_some() {
            // His band picker isn't here yet: just leave digit mode.
            self.digit_exit(&st);
            return;
        }
        for (i, p) in UPage::ROW.iter().enumerate() {
            if inr(32 + i as i32 * 50, 212, 46, 40) {
                match p {
                    UPage::Tune => uber::input(80, 1),
                    UPage::Vol => uber::input(20, 1),
                    _ => {}
                }
                return;
            }
        }
        if inr(43, 268, 70, 30) {
            uber::input(17, 1); // mode hold (his picker isn't here yet)
        } else if inr(247, 268, 70, 30) {
            uber::input(21, 1);
        } else if inr(124, 263, 40, 40) {
            uber::input(80, 1); // the padlock acts on any release
        } else if inr(196, 263, 40, 40) {
            uber::input(85, 1); // zoom reset
        }
    }

    /// SNR round the LED ring (his `led_ring_snr`): from 6 o'clock clockwise,
    /// red / amber / green by level.
    fn uber_ring(&mut self) -> [RGB8; RING_LEDS] {
        let st = uber::state();
        let mut leds = [RGB8::new(10, 14, 28); RING_LEDS];
        let Some(snr) = st.snr.filter(|_| st.connected && st.valid) else {
            return [RGB8::default(); RING_LEDS];
        };
        self.led_level = if snr > self.led_level { snr } else { self.led_level + (snr - self.led_level) * 0.15 };
        let lv = self.led_level;
        let frac = ((lv + 5.0) / 35.0).clamp(0.0, 1.0);
        let col = if lv >= 15.0 {
            (34.0, 197.0, 94.0)
        } else if lv >= 6.0 {
            (251.0, 191.0, 36.0)
        } else {
            (239.0, 68.0, 68.0)
        };
        let sp = 360.0 / RING_LEDS as f32;
        for (i, l) in leds.iter_mut().enumerate() {
            let rel = (i as f32 * sp + 180.0) % 360.0;
            let on = ((frac * 360.0 - rel) / sp + 0.5).clamp(0.0, 1.0);
            if on > 0.0 {
                *l = RGB8::new((col.0 * on) as u8, (col.1 * on) as u8, (col.2 * on) as u8);
            }
        }
        leds
    }
}

/// Powers of ten only (digit tuning skips 500, 5000, 9000).
trait Pow10 {
    fn is_pow10(&self) -> bool;
}
impl Pow10 for u32 {
    fn is_pow10(&self) -> bool {
        let mut v = *self;
        while v >= 10 && v % 10 == 0 {
            v /= 10;
        }
        v == 1
    }
}

/// FNV-1a of the UberSDR state and screen state, by their Debug text: tells
/// whether anything outside the frequency rows changed.
fn fingerprint(st: &dial_view::uber_view::UberState, ui: &UberUi, marks: (i32, i32, i32)) -> u64 {
    struct Fnv(u64);
    impl core::fmt::Write for Fnv {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for &b in s.as_bytes() {
                self.0 = (self.0 ^ b as u64).wrapping_mul(0x100_0000_01b3);
            }
            Ok(())
        }
    }
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    let _ = write!(h, "{st:?}{ui:?}{marks:?}");
    h.0
}
