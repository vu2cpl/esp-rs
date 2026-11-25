//! madpsy's menu on the UberSDR screen (the cog), the start-up chooser, the
//! screen saver and sleep (UberSDR Dial v1.10.4 `src/ui/menu.cpp`,
//! `screen_mode_select.cpp`; drawing in `view/src/uber_menu.rs`).
//!
//! A setting changes at once (a knob turn in a sheet too) and is saved to
//! flash when its sheet closes.

use dial_view::uber_menu::{self as m, Choice, Row};
use dial_view::uber_view::{ACCENT, ACCENT2, Bg};
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};

use super::Ui;
use crate::{
    display::{Frame, Panel},
    hw::{self, EVENTS, Event},
    radio::{self, uber},
    settings::Settings,
    shared,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Menu {
    #[default]
    Off,
    List,
    /// A setting's sheet (index into [`ITEMS`]).
    Sheet(usize),
    /// The mic test.
    Mic,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Saver {
    #[default]
    Awake,
    Dim,
    Off,
    /// The background stops (Spectrum off).
    SpecOff,
}

/// The first three rows switch the dial to the modes it is not in.
const BACK: usize = 0;
const SWITCH: usize = 1;
const SWITCH2: usize = 2;
const BG: usize = 3;
const SPEED: usize = 4;
const READOUT: usize = 5;
const BRIGHT: usize = 6;
const HAPTICS: usize = 7;
const SAVER: usize = 8;
const SAVER_AFTER: usize = 9;
const OFF_AFTER: usize = 10;
const SLEEP: usize = 11;
const MIC: usize = 12;
const RESTART: usize = 13;
const CLOSE: usize = 14;
const N_ITEMS: usize = 15;

const ITEMS: [(&str, &str); N_ITEMS] = [
    ("\u{f053}", "Flex radio"),
    ("\u{f028}", "Receiver"),
    ("\u{f028}", "Receiver"),
    ("\u{f03e}", "Background"),
    ("\u{f0e7}", "Background speed"),
    ("\u{f06e}", "Centre readout"),
    ("\u{f06e}", "Brightness"),
    ("\u{f0f3}", "Haptics"),
    ("\u{f070}", "Screen saver"),
    ("\u{f079}", "Saver after"),
    ("\u{f079}", "Off after"),
    ("\u{f019}", "Sleep after"),
    ("\u{f095}", "Mic test"),
    ("\u{f021}", "Restart"),
    ("\u{f00d}", "Close"),
];

/// Screen saver sheet order -> `saver_mode` (0 dim, 1 off, 2 spectrum off,
/// 3 never, 4 dim then off).
const SAVER_ORDER: [u8; 5] = [0, 1, 4, 2, 3];
const SAVER_SECS: [u16; 5] = [30, 60, 120, 300, 600];
/// Dim, then off: 0 = Auto (3 x the saver time).
const OFF_SECS: [u16; 6] = [0, 300, 600, 1200, 1800, 3600];
/// 0 = never.
const SLEEP_MINS: [u16; 5] = [15, 30, 60, 120, 0];
const BRIGHTS: [u8; 5] = [20, 40, 60, 80, 100];

fn choices(item: usize) -> &'static [&'static str] {
    match item {
        BG => &["Off", "Waterfall", "Spectrum", "Both"],
        SPEED => &["Battery\n5/s", "Smooth\n10/s"],
        READOUT => &["Off", "SNR", "dBFS", "S-meter"],
        BRIGHT => &["20%", "40%", "60%", "80%", "100%"],
        HAPTICS => &["On", "Off"],
        SAVER => &["Dim", "Screen off", "Dim, then\noff", "Spectrum\noff", "Never"],
        SAVER_AFTER => &["30 s", "1 min", "2 min", "5 min", "10 min"],
        OFF_AFTER => &["Auto", "5 min", "10 min", "20 min", "30 min", "1 h"],
        SLEEP => &["15 min", "30 min", "1 h", "2 h", "Never"],
        RESTART => &["Cancel", "Restart"],
        _ => &[],
    }
}

/// The entry nearest `v`.
fn nearest<T: Copy + Into<i32>>(list: &[T], v: T) -> usize {
    let v = v.into();
    (0..list.len()).min_by_key(|&i| (list[i].into() - v).abs()).unwrap_or(0)
}

fn current(item: usize, s: &Prefs) -> Option<usize> {
    Some(match item {
        BG => s.bg.min(3) as usize,
        SPEED => s.wf_smooth as usize,
        READOUT => s.readout.min(3) as usize,
        BRIGHT => nearest(&BRIGHTS, s.brightness),
        HAPTICS => !s.haptic as usize,
        SAVER => SAVER_ORDER.iter().position(|m| *m == s.saver_mode).unwrap_or(4),
        SAVER_AFTER => nearest(&SAVER_SECS, s.saver_secs),
        OFF_AFTER => OFF_SECS.iter().position(|v| *v == s.saver_off_secs).unwrap_or_else(|| nearest(&OFF_SECS, s.saver_off_secs)),
        SLEEP => SLEEP_MINS.iter().position(|v| *v == s.sleep_mins).unwrap_or_else(|| nearest(&SLEEP_MINS, s.sleep_mins)),
        _ => return None,
    })
}

fn set(item: usize, i: usize, s: &mut Prefs) {
    match item {
        BG => s.bg = i as u8,
        SPEED => s.wf_smooth = i == 1,
        READOUT => s.readout = i as u8,
        BRIGHT => s.brightness = BRIGHTS[i],
        HAPTICS => s.haptic = i == 0,
        SAVER => s.saver_mode = SAVER_ORDER[i],
        SAVER_AFTER => s.saver_secs = SAVER_SECS[i],
        OFF_AFTER => s.saver_off_secs = OFF_SECS[i],
        SLEEP => s.sleep_mins = SLEEP_MINS[i],
        _ => {}
    }
}

/// Where the menu is (a mode, as `radio::start` takes it).
fn where_now() -> u8 {
    radio::mode_now()
}

/// The modes in the order they are offered: Flex Controller, Flex TRX,
/// UberSDR Controller, UberSDR Receiver.
pub(crate) const MODE_ORDER: [u8; 4] = [0, 3, 1, 2];

/// A switch row: (icon, title, value, mode it starts). The three rows offer
/// the three modes the dial is not in, in [`MODE_ORDER`].
fn switch_row(item: usize, at: u8) -> (&'static str, &'static str, &'static str, u8) {
    let mode = MODE_ORDER.iter().copied().filter(|m| *m != at).nth(item).unwrap_or(0);
    match mode {
        0 => ("\u{f1eb}", "Flex Controller", "with AetherSDR", 0),
        3 => ("\u{f095}", "Flex TRX", "stand-alone", 3),
        1 => ("\u{f293}", "Uber Controller", "web page", 1),
        _ => ("\u{f028}", "Uber Receiver", "on Wi-Fi", 2),
    }
}

/// The list; its first three rows switch the dial (see [`switch_row`]).
fn rows(s: &Prefs, at: u8) -> [Row<'static>; N_ITEMS] {
    core::array::from_fn(|i| {
        if i <= SWITCH2 {
            let (icon, title, value, _) = switch_row(i, at);
            return Row { icon, title, value: Some(value) };
        }
        Row {
            icon: ITEMS[i].0,
            title: ITEMS[i].1,
            value: match i {
                CLOSE => None,
                RESTART => Some("choose the mode"),
                MIC => Some("level and playback"),
                _ => current(i, s).map(|c| choices(i)[c]),
            },
        }
    })
}

/// The settings the menu changes (a copy of the whole [`Settings`] would
/// cost core 0 stack: the UI task lives in static RAM).
#[derive(Clone, Copy, Debug)]
pub(super) struct Prefs {
    bg: u8,
    wf_smooth: bool,
    readout: u8,
    brightness: u8,
    haptic: bool,
    saver_mode: u8,
    saver_secs: u16,
    saver_off_secs: u16,
    sleep_mins: u16,
}

impl Prefs {
    fn of(s: &Settings) -> Self {
        Self {
            bg: s.bg,
            wf_smooth: s.wf_smooth,
            readout: s.readout,
            brightness: s.brightness,
            haptic: s.haptic,
            saver_mode: s.saver_mode,
            saver_secs: s.saver_secs,
            saver_off_secs: s.saver_off_secs,
            sleep_mins: s.sleep_mins,
        }
    }

    fn write(&self, s: &mut Settings) {
        s.bg = self.bg;
        s.wf_smooth = self.wf_smooth;
        s.readout = self.readout;
        s.brightness = self.brightness;
        s.haptic = self.haptic;
        s.saver_mode = self.saver_mode;
        s.saver_secs = self.saver_secs;
        s.saver_off_secs = self.saver_off_secs;
        s.sleep_mins = self.sleep_mins;
    }
}

const TITLE: &str = "C O N T R O L L E R";
const TITLE_RX: &str = "R E C E I V E R";
const TITLE_TRX: &str = "F L E X   T R X";
const MODE_NAMES: [&str; 4] = ["Flex Controller", "UberSDR Controller", "UberSDR Receiver", "Flex TRX"];
/// The start-up choices, in [`MODE_ORDER`] (madpsy's screen_mode_select,
/// plus the Flex's two).
pub(crate) const CHOICES: [Choice<'static>; 4] = [
    Choice { icon: "\u{f1eb}", title: "CONTROLLER", sub: "Flex", colour: ACCENT },
    Choice { icon: "\u{f095}", title: "TRX", sub: "Flex", colour: ACCENT },
    Choice { icon: "\u{f293}", title: "CONTROLLER", sub: "UberSDR", colour: ACCENT2 },
    Choice { icon: "\u{f028}", title: "RECEIVER", sub: "UberSDR", colour: ACCENT2 },
];
const TITLE_FLEX: &str = "S E T T I N G S";
/// Knob step in the list (px).
const SCROLL: i32 = 50;

impl Ui {
    fn cfg(&self) -> Prefs {
        self.m_edit.unwrap_or_else(|| Prefs::of(&shared::settings()))
    }

    /// Use these settings now (at boot, and as the menu changes them).
    pub(super) fn apply(&mut self, s: &Prefs) {
        if s.bg != self.bg_set {
            self.bg_set = s.bg;
            if self.saver != Saver::SpecOff {
                self.wf.set_bg(Bg::from_u8(s.bg));
            }
            self.u_full = true;
        }
        if s.readout != self.uui.readout {
            self.uui.readout = s.readout;
            self.wf.set_readout(s.readout);
            self.u_full = true;
        }
        let rate = if s.wf_smooth { 10 } else { 5 };
        if uber::WF_RATE.swap(rate, core::sync::atomic::Ordering::Relaxed) != rate {
            uber::input(96, uber::wf_rate() as i8);
        }
        self.bright = s.brightness.clamp(10, 100);
        hw::HAPTIC_ON.store(s.haptic, core::sync::atomic::Ordering::Relaxed);
        self.sv = (s.saver_mode, s.saver_secs.max(10), s.saver_off_secs, s.sleep_mins);
    }

    fn choose(&mut self, item: usize, i: usize) {
        let mut s = self.cfg();
        set(item, i, &mut s);
        self.apply(&s);
        self.m_edit = Some(s);
    }

    /// Save what the menu changed.
    fn commit(&mut self) {
        if let Some(p) = self.m_edit.take() {
            let mut s = shared::settings();
            p.write(&mut s);
            shared::save_soon(s, false);
        }
    }

    /// Use the saved settings (at boot).
    pub(super) fn apply_saved(&mut self) {
        self.apply(&Prefs::of(&shared::settings()));
    }

    pub(super) fn menu_open(&mut self) {
        self.menu = Menu::List;
        self.m_scroll = 0;
        self.m_dirty = true;
    }

    pub(super) fn menu_close(&mut self) {
        crate::mic::TESTING.store(false, core::sync::atomic::Ordering::Relaxed);
        self.commit();
        self.menu = Menu::Off;
        self.u_full = true;
    }

    pub(super) fn menu_knob(&mut self, dir: i32) {
        match self.menu {
            Menu::Off | Menu::Mic => return,
            Menu::List => {
                let r = rows(&self.cfg(), where_now());
                let max = (m::content_h(&r) - (m::LIST_Y1 - m::LIST_Y0)).max(0);
                self.m_scroll = (self.m_scroll + dir * SCROLL).clamp(0, max);
            }
            Menu::Sheet(item) => {
                let n = choices(item).len() as i32;
                if let Some(cur) = current(item, &self.cfg()) {
                    let next = (cur as i32 + dir).clamp(0, n - 1) as usize;
                    if next != cur {
                        self.choose(item, next);
                    }
                }
            }
        }
        self.m_dirty = true;
    }

    /// A swipe drags the list with the finger.
    pub(super) fn menu_swipe(&mut self, dy: i32) {
        if self.menu == Menu::List {
            let r = rows(&self.cfg(), where_now());
            let max = (m::content_h(&r) - (m::LIST_Y1 - m::LIST_Y0)).max(0);
            self.m_scroll = (self.m_scroll - dy).clamp(0, max);
            self.m_dirty = true;
        }
    }

    pub(super) fn menu_tap(&mut self, x: i32, y: i32) {
        log::info!("menu: tap {x},{y} in {:?} (scroll {})", self.menu, self.m_scroll);
        match self.menu {
            Menu::Off => return,
            Menu::List => {
                let r = rows(&self.cfg(), where_now());
                match m::row_at(&r, self.m_scroll, x, y) {
                    Some(i @ (BACK | SWITCH | SWITCH2)) => {
                        let mode = switch_row(i, where_now()).3;
                        log::info!("menu: switch to {}", MODE_NAMES[mode as usize]);
                        self.menu_close();
                        radio::start(mode);
                        return;
                    }
                    Some(CLOSE) => {
                        self.menu_close();
                        return;
                    }
                    Some(MIC) => {
                        crate::mic::TESTING.store(true, core::sync::atomic::Ordering::Relaxed);
                        self.menu = Menu::Mic;
                    }
                    Some(i) => self.menu = Menu::Sheet(i),
                    // Above or below the list (the title, the empty band):
                    // back to the UberSDR screen.
                    None if !(m::LIST_Y0..m::LIST_Y1).contains(&y) => {
                        self.menu_close();
                        return;
                    }
                    None => return,
                }
            }
            Menu::Mic => {
                let (bx, by, br) = m::BACK;
                let (cx, cy, size) = m::MIC_BTN;
                if (x - bx).pow(2) + (y - by).pow(2) <= (br + 12).pow(2) || y > by + br {
                    crate::mic::TESTING.store(false, core::sync::atomic::Ordering::Relaxed);
                    self.menu = Menu::List;
                } else if (x - cx).pow(2) + (y - cy).pow(2) <= (size / 2 + 10).pow(2) {
                    crate::mic::RECORD.signal(());
                } else {
                    return;
                }
            }
            Menu::Sheet(item) => {
                let (bx, by, br) = m::BACK;
                if (x - bx).pow(2) + (y - by).pow(2) <= (br + 8).pow(2) {
                    self.commit();
                    self.menu = Menu::List;
                } else if let Some(i) = m::sheet_buttons(choices(item).len())
                    .iter()
                    .position(|(cx, cy, size)| (x - cx).pow(2) + (y - cy).pow(2) <= (size / 2).pow(2))
                {
                    if item == RESTART {
                        if i == 1 {
                            let mut s = shared::settings();
                            if let Some(p) = self.m_edit.take() {
                                p.write(&mut s);
                            }
                            log::info!("menu: restarting");
                            shared::save_soon(s, true);
                        }
                    } else {
                        self.choose(item, i);
                        self.commit();
                    }
                    self.menu = Menu::List;
                } else {
                    return;
                }
            }
        }
        self.m_dirty = true;
    }

    /// Draw the menu if it changed; the rows to send.
    pub(super) fn draw_menu(&mut self, fb: &mut Frame) -> (usize, usize) {
        // The waterfall keeps going underneath.
        while let Ok(l) = uber::LINES.try_receive() {
            let pts = l.pts.map(|b| b as f32 / 2.0 - 160.0);
            self.wf.line(&pts, l.center, l.span);
        }
        self.u_q.clear();
        // The mic test's meter moves on its own (the mic task wakes the UI).
        if self.menu == Menu::Mic {
            self.m_dirty = true;
        }
        if !self.m_dirty {
            return (0, 0);
        }
        self.m_dirty = false;
        let s = self.cfg();
        match self.menu {
            Menu::Off => return (0, 0),
            Menu::List => {
                let at = where_now();
                let title = [TITLE_FLEX, TITLE, TITLE_RX, TITLE_TRX][at as usize];
                m::list(fb, title, if at == 1 || at == 2 { ACCENT2 } else { ACCENT }, &rows(&s, at), self.m_scroll)
            }
            Menu::Sheet(RESTART) => m::sheet(fb, "Restart?", ACCENT2, choices(RESTART), None),
            Menu::Mic => {
                use core::sync::atomic::Ordering::Relaxed;
                use crate::mic;
                let st = match mic::STATE.load(Relaxed) {
                    0 => m::MicState::Failed,
                    2 => m::MicState::Recording,
                    3 => m::MicState::Playing,
                    _ => m::MicState::Listening,
                };
                let d = |a: &core::sync::atomic::AtomicI32| a.load(Relaxed) as f32 / 10.0;
                let secs = mic::RECORDED.load(Relaxed) as f32 / mic::RATE as f32;
                m::mic_test(fb, d(&mic::RMS), d(&mic::PEAK), st, secs);
            }
            Menu::Sheet(i) => m::sheet(fb, ITEMS[i].1, ACCENT2, choices(i), current(i, &s)),
        }
        (0, 360)
    }

    // ---------------------------------------------------------- saver

    /// Any input: the dial is in use. Returns true when the input only woke
    /// the screen (and does nothing else).
    pub(super) fn touch_wake(&mut self) -> bool {
        self.idle_at = Instant::now();
        if self.saver == Saver::Awake {
            return false;
        }
        if self.saver == Saver::SpecOff {
            self.wf.set_bg(Bg::from_u8(self.bg_set));
        }
        self.saver = Saver::Awake;
        self.u_full = true;
        true
    }

    fn saver_times(&self) -> (Duration, Duration, Duration) {
        let (_, secs, off, sleep) = self.sv;
        let off = if off == 0 { 3 * secs as u64 } else { off as u64 };
        (Duration::from_secs(secs as u64), Duration::from_secs(off), Duration::from_secs(sleep as u64 * 60))
    }

    /// When the saver or sleep may next change.
    pub(super) fn saver_wake_at(&self) -> Instant {
        let (dim, off, sleep) = self.saver_times();
        let mut t = Instant::now() + Duration::from_secs(3600);
        if self.sv.0 != 3 {
            for d in [dim, off] {
                if self.idle_at + d > Instant::now() {
                    t = t.min(self.idle_at + d);
                }
            }
        }
        if self.sv.3 > 0 {
            t = t.min(self.idle_at + sleep);
        }
        t
    }

    /// Dim / blank / stop the background after the idle time; ask for deep
    /// sleep after the sleep time (no page connected, not transmitting).
    pub(super) fn saver_tick(&mut self) {
        if self.tx_on || self.menu != Menu::Off {
            self.idle_at = Instant::now();
        }
        let idle = self.idle_at.elapsed();
        let (dim, off, sleep) = self.saver_times();
        let want = match self.sv.0 {
            0 if idle >= dim => Saver::Dim,
            1 if idle >= dim => Saver::Off,
            2 if idle >= dim => Saver::SpecOff,
            4 if idle >= off => Saver::Off,
            4 if idle >= dim => Saver::Dim,
            _ => Saver::Awake,
        };
        if want != self.saver {
            if want == Saver::SpecOff {
                self.wf.set_bg(Bg::Off);
            } else if self.saver == Saver::SpecOff {
                self.wf.set_bg(Bg::from_u8(self.bg_set));
            }
            log::info!("saver: {want:?}");
            self.saver = want;
            self.u_full = true;
        }
        if self.sv.3 > 0 && idle >= sleep && !uber::state().connected && !self.sleeping {
            log::info!("sleep: idle {} min", self.sv.3);
            self.sleeping = true;
        }
    }

    /// The backlight level for the saver state.
    pub(super) fn backlight_pct(&self) -> u8 {
        if self.sleeping {
            return 0;
        }
        match self.saver {
            Saver::Awake | Saver::SpecOff => self.bright,
            Saver::Dim => self.bright.min(10),
            Saver::Off => 0,
        }
    }

    /// The screen is dark (LED ring off too).
    pub(super) fn dark(&self) -> bool {
        self.sleeping || self.saver == Saver::Off
    }

    // ---------------------------------------------------------- chooser

    /// "How shall we start?": the knob picks, a tap starts; the last choice
    /// starts by itself after 10 s untouched.
    pub(super) async fn chooser(&mut self, panel: &mut Panel, fb: &mut Frame) {
        let saved = shared::settings().start_mode;
        let mut sel = MODE_ORDER.iter().position(|m| *m == saved).unwrap_or(0);
        let list = CHOICES;
        let mut at = Instant::now();
        let mut drawn = usize::MAX;
        loop {
            if drawn != sel {
                m::chooser(fb, "VU2CPL Knob Dial", &list, sel);
                panel.flush(fb);
                drawn = sel;
            }
            match select(EVENTS.receive(), Timer::at(at + Duration::from_secs(10))).await {
                Either::First(Event::Knob { dir, .. }) => {
                    hw::HAPTIC.signal(hw::Buzz::Tick);
                    sel = (sel as i32 + dir as i32).clamp(0, 3) as usize;
                    at = Instant::now();
                }
                Either::First(Event::Tap { x, y }) => {
                    hw::HAPTIC.signal(hw::Buzz::Click);
                    if let Some(i) = (0..4).find(|&i| {
                        let (cx, cy, _) = m::chooser_at(4, i);
                        (x as i32 - cx).abs() < 54 && (y as i32 - cy).abs() < 50
                    }) {
                        sel = i;
                    }
                    break;
                }
                Either::First(_) => at = Instant::now(),
                Either::Second(()) => break,
            }
        }
        let mode = MODE_ORDER[sel];
        log::info!("start: {}", MODE_NAMES[mode as usize]);
        if mode != saved {
            let mut s = shared::settings();
            s.start_mode = mode;
            shared::save_soon(s, false);
        }
        radio::start(mode);
    }
}
