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
    /// Receiver mode: the receivers to choose from.
    Receivers,
    /// The remembered Wi-Fi networks to choose from.
    Wifi,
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
/// Receiver mode only (shown second, see [`order`]).
const RECV: usize = 15;
/// The Flex modes only: the WireGuard tunnel (after the switch rows).
const VPN: usize = 16;
/// Every mode: the Wi-Fi network (before Restart).
const WIFI: usize = 17;
const N_ITEMS: usize = 18;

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
    ("\u{f028}", "Choose receiver"),
    ("\u{f1eb}", "VPN tunnel"),
    ("\u{f1eb}", "Wi-Fi"),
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
        RESTART => &["Cancel", "Restart", "Wi-Fi\nsetup"],
        VPN => &["Off", "Auto", "Always"],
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
        VPN => s.wg_mode.min(2) as usize,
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
        VPN => s.wg_mode = i as u8,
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

/// The items in the order the list shows them: "Choose receiver" second,
/// in Receiver mode only.
fn order(at: u8) -> heapless::Vec<usize, N_ITEMS> {
    let mut v = heapless::Vec::new();
    for i in 0..RECV {
        if i == RESTART {
            let _ = v.push(WIFI);
        }
        let _ = v.push(i);
        if i == BACK && at == 2 {
            let _ = v.push(RECV);
        }
        if i == SWITCH2 && (at == 0 || at == 3) {
            let _ = v.push(VPN);
        }
    }
    v
}

/// The list; three of its rows switch the dial (see [`switch_row`]).
/// `recv` = the receiver in use, for the "Choose receiver" row.
fn rows<'a>(s: &Prefs, at: u8, recv: &'a str, wifi: &'a str) -> heapless::Vec<Row<'a>, N_ITEMS> {
    order(at)
        .into_iter()
        .map(|i| {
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
                    RECV => Some(recv),
                    WIFI => Some(wifi),
                    _ => current(i, s).map(|c| choices(i)[c]),
                },
            }
        })
        .collect()
}

/// The Wi-Fi row's value: the chosen network, or Auto and the one in use.
fn wifi_label() -> heapless::String<48> {
    use core::fmt::Write as _;
    let pick = shared::with_settings(|s| s.wifi_pick.clone());
    let now = shared::wifi_now();
    let up = crate::radio::flexaudio::RSSI.load(core::sync::atomic::Ordering::Relaxed) != 0;
    let mut s = heapless::String::new();
    let _ = match (pick.is_empty(), up && !now.is_empty()) {
        (true, true) => write!(s, "Auto: {now}"),
        (true, false) => write!(s, "Auto"),
        (false, _) => write!(s, "{pick}"),
    };
    s
}

/// The Wi-Fi list's rows: Back, Auto, then each remembered network with
/// how the dial hears it. (icon, title, value)
fn wifi_rows() -> heapless::Vec<(&'static str, heapless::String<48>, heapless::String<40>), { 2 + crate::settings::NETS }> {
    use core::fmt::Write as _;
    let now = shared::wifi_now();
    let rssi = crate::radio::flexaudio::RSSI.load(core::sync::atomic::Ordering::Relaxed);
    let heard = shared::nets();
    shared::with_settings(|st| {
    let mut v = heapless::Vec::new();
    let mut t: heapless::String<48> = heapless::String::new();
    let _ = t.push_str("Back");
    let _ = v.push(("\u{f053}", t, heapless::String::new()));
    let mut t: heapless::String<48> = heapless::String::new();
    let _ = t.push_str("Auto");
    if st.wifi_pick.is_empty() {
        let _ = t.push_str("\tin use");
    }
    let mut val: heapless::String<40> = heapless::String::new();
    let _ = val.push_str("strongest heard");
    let _ = v.push(("\u{f1eb}", t, val));
    // The name over "on, -66 dBm" / "-48 dBm" (heard) / "not heard"; the
    // chosen one says "chosen". Short: the row cuts text at its edge.
    for (name, _) in st.nets() {
        let on = now.as_str() == name && rssi != 0;
        let dbm = if on { Some(rssi) } else { heard.iter().find(|n| n.0.as_str() == name).map(|n| n.1 as i32) };
        let mut t: heapless::String<48> = heapless::String::new();
        let _ = t.push_str(name);
        let mut val: heapless::String<40> = heapless::String::new();
        let chosen = st.wifi_pick.as_str() == name;
        let _ = match (chosen, on, dbm) {
            (true, _, Some(d)) => write!(val, "chosen, {d} dBm"),
            (true, _, None) => write!(val, "chosen, not heard"),
            (false, true, Some(d)) => write!(val, "on, {d} dBm"),
            (false, _, Some(d)) => write!(val, "{d} dBm"),
            (false, _, None) => write!(val, "not heard"),
        };
        let _ = v.push(("\u{f1eb}", t, val));
    }
    v
    })
}

/// The receiver in use, as the menu names it.
fn recv_name() -> heapless::String<64> {
    let srv = shared::with_settings(|s| s.uber_server.clone());
    let mut s = heapless::String::new();
    if srv.trim().is_empty() {
        let _ = s.push_str(HOME_NAME);
    } else {
        // UberSDR's own names are "<call>.tunnel.ubersdr.org": the call says it.
        let host = crate::net::Server::parse(&srv).host;
        let _ = s.push_str(host.strip_suffix(".ubersdr.org").and_then(|h| h.rsplit_once('.')).map_or(host.as_str(), |(call, _)| call));
    }
    s
}

/// How far the Wi-Fi list scrolls.
fn wifi_max() -> i32 {
    let w = wifi_rows();
    let r: heapless::Vec<Row, { 2 + crate::settings::NETS }> =
        w.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (k > 0).then_some(v.as_str()) }).collect();
    (m::content_h(&r) - (m::LIST_Y1 - m::LIST_Y0)).max(0)
}

/// The home receiver (the setting left blank) in the receiver list.
const HOME_NAME: &str = "VU2CPL  home";
/// Rows of the receiver list before the public ones: Back, home.
const RECV_HEAD: usize = 2;
/// The most rows of it on the screen at once.
const RECV_WIN: usize = 8;

/// The receiver list's row `i`: (icon, title, value). After the public
/// receivers comes one row for the list itself (fetching / failed / refresh).
fn recv_row(i: usize, cur: &crate::net::Server) -> (&'static str, heapless::String<24>, heapless::String<40>) {
    use core::fmt::Write as _;
    use crate::radio::instances::{self as inst, State};
    let mut title: heapless::String<24> = heapless::String::new();
    let mut value: heapless::String<40> = heapless::String::new();
    let n = inst::count();
    let icon = match i {
        0 => {
            let _ = title.push_str("Back");
            "\u{f053}"
        }
        1 => {
            let _ = title.push_str(HOME_NAME);
            let home = crate::net::Server::parse("");
            if *cur == home {
                let _ = title.push_str("\tin use");
            }
            let _ = value.push_str(&home.host);
            "\u{f1eb}"
        }
        _ if i - RECV_HEAD < n => match inst::get(i - RECV_HEAD) {
            Some(r) => {
                // "CALL      free/places" over "1234 km  Place" (the list
                // cuts the place off at the row's edge).
                let _ = title.push_str(&r.call);
                let _ = if crate::net::Server::parse(&r.url) == *cur {
                    write!(title, "\tin use")
                } else if r.free == 0 && r.max > 0 {
                    write!(title, "\tfull")
                } else {
                    write!(title, "\t{}/{}", r.free, r.max)
                };
                if r.km != u16::MAX {
                    let _ = write!(value, "{} km  ", r.km);
                }
                for ch in r.loc.chars().take(30usize.saturating_sub(value.len())) {
                    let _ = value.push(ch);
                }
                "\u{f028}"
            }
            None => "\u{f028}",
        },
        _ => {
            let _ = title.push_str("Public list");
            let _ = match inst::state() {
                State::Fetching | State::None => write!(value, "fetching... {n}"),
                State::Failed => write!(value, "not reached: retry"),
                State::Ready => write!(value, "tap to refresh"),
            };
            "\u{f021}"
        }
    };
    (icon, title, value)
}

/// Rows in the receiver list now.
fn recv_len() -> usize {
    RECV_HEAD + crate::radio::instances::count() + 1
}

/// Height of a row of the receiver list and the gap under it (all its rows
/// are two-line ones but Back).
fn recv_pitch() -> (i32, i32) {
    let two = Row { icon: "", title: "", value: Some("") };
    let one = Row { icon: "", title: "", value: None };
    let gap = m::content_h(&[two, two]) - 2 * m::row_h(&two);
    (m::row_h(&one) + gap, m::row_h(&two) + gap)
}

/// Where row `i` of the receiver list starts (px from the list's top).
fn recv_top(i: usize) -> i32 {
    let (first, pitch) = recv_pitch();
    if i == 0 { 0 } else { first + (i as i32 - 1) * pitch }
}

/// The first row of the receiver list on the screen when scrolled by `scroll`.
fn recv_first(scroll: i32) -> usize {
    let (first, pitch) = recv_pitch();
    if scroll < first { 0 } else { 1 + ((scroll - first) / pitch) as usize }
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
    wg_mode: u8,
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
            wg_mode: s.wg_mode,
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
        s.wg_mode = self.wg_mode;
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
        self.m_edit.unwrap_or_else(|| shared::with_settings(Prefs::of))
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
            shared::update_soon(|s| p.write(s), false);
        }
    }

    /// Use the saved settings (at boot).
    pub(super) fn apply_saved(&mut self) {
        self.apply(&shared::with_settings(Prefs::of));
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

    /// The receiver list, from the menu or (`auto`) because the receiver
    /// in use could not be reached. Fetches the public list if there is none.
    pub(super) fn receivers_open(&mut self, auto: bool) {
        use crate::radio::instances::{self as inst, State};
        if inst::state() != State::Ready && inst::state() != State::Fetching {
            inst::fetch();
        }
        self.m_keep = self.m_scroll;
        self.menu = Menu::Receivers;
        self.m_auto = auto;
        self.m_scroll = 0;
        self.m_dirty = true;
    }

    /// How far the receiver list scrolls.
    fn recv_max(&self) -> i32 {
        let n = recv_len();
        let h = recv_top(n - 1) + recv_pitch().1;
        (h - (m::LIST_Y1 - m::LIST_Y0)).max(0)
    }

    /// The receiver list was opened because the receiver was not reached.
    pub(super) fn receivers_offer(&mut self) {
        if crate::radio::instances::OFFER.swap(false, core::sync::atomic::Ordering::Relaxed)
            && self.menu == Menu::Off
            && where_now() == 2
        {
            log::info!("menu: receiver not reached, offering the list");
            self.receivers_open(true);
        }
    }

    pub(super) fn menu_knob(&mut self, dir: i32) {
        match self.menu {
            Menu::Off | Menu::Mic => return,
            Menu::Receivers => {
                self.m_scroll = (self.m_scroll + dir * SCROLL).clamp(0, self.recv_max());
            }
            Menu::Wifi => {
                self.m_scroll = (self.m_scroll + dir * SCROLL).clamp(0, wifi_max());
            }
            Menu::List => {
                let name = recv_name();
                let wifi = wifi_label();
                let r = rows(&self.cfg(), where_now(), &name, &wifi);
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
            let name = recv_name();
            let wifi = wifi_label();
            let r = rows(&self.cfg(), where_now(), &name, &wifi);
            let max = (m::content_h(&r) - (m::LIST_Y1 - m::LIST_Y0)).max(0);
            self.m_scroll = (self.m_scroll - dy).clamp(0, max);
            self.m_dirty = true;
        } else if self.menu == Menu::Receivers {
            self.m_scroll = (self.m_scroll - dy).clamp(0, self.recv_max());
            self.m_dirty = true;
        } else if self.menu == Menu::Wifi {
            self.m_scroll = (self.m_scroll - dy).clamp(0, wifi_max());
            self.m_dirty = true;
        }
    }

    pub(super) fn menu_tap(&mut self, x: i32, y: i32) {
        log::info!("menu: tap {x},{y} in {:?} (scroll {})", self.menu, self.m_scroll);
        match self.menu {
            Menu::Off => return,
            Menu::Receivers => {
                use crate::radio::instances as inst;
                // The same rows as drawn: a window of the list.
                let first = recv_first(self.m_scroll);
                let cur = crate::net::Server::current();
                let n = recv_len();
                let texts: heapless::Vec<_, RECV_WIN> = (first..n.min(first + RECV_WIN)).map(|i| recv_row(i, &cur)).collect();
                let r: heapless::Vec<Row, RECV_WIN> =
                    texts.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (first + k > 0).then_some(v.as_str()) }).collect();
                match m::row_at(&r, self.m_scroll - recv_top(first), x, y).map(|i| i + first) {
                    Some(0) => {
                        if self.m_auto {
                            self.menu_close();
                            return;
                        }
                        self.menu = Menu::List;
                        self.m_scroll = self.m_keep;
                    }
                    Some(1) => {
                        inst::choose("");
                        self.menu_close();
                        return;
                    }
                    Some(i) if i == n - 1 => {
                        if inst::state() != inst::State::Fetching {
                            inst::fetch();
                            self.m_scroll = 0;
                        }
                    }
                    Some(i) => {
                        if let Some(rx) = inst::get(i - RECV_HEAD) {
                            inst::choose(&rx.url);
                            self.menu_close();
                        }
                        return;
                    }
                    None if !(m::LIST_Y0..m::LIST_Y1).contains(&y) => {
                        self.menu_close();
                        return;
                    }
                    None => return,
                }
            }
            Menu::Wifi => {
                let w = wifi_rows();
                let r: heapless::Vec<Row, { 2 + crate::settings::NETS }> =
                    w.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (k > 0).then_some(v.as_str()) }).collect();
                match m::row_at(&r, self.m_scroll, x, y) {
                    Some(0) => {
                        self.menu = Menu::List;
                        self.m_scroll = self.m_keep;
                    }
                    Some(i) => {
                        // Auto (row 1) or a network by its name.
                        let pick = if i == 1 { "" } else { w[i].1.split('\t').next().unwrap_or("") };
                        let edit = self.m_edit.take();
                        let changed = shared::with_settings(|s| s.wifi_pick.as_str() != pick);
                        if edit.is_some() || changed {
                            shared::update_soon(
                                |s| {
                                    if let Some(p) = edit {
                                        p.write(s);
                                    }
                                    s.wifi_pick.clear();
                                    let _ = s.wifi_pick.push_str(pick);
                                },
                                false,
                            );
                        }
                        if changed {
                            log::info!("menu: Wi-Fi {}", if pick.is_empty() { "Auto" } else { pick });
                            // Join again unless Auto keeps the network in use.
                            if !pick.is_empty() || shared::wifi_now().is_empty() {
                                shared::WIFI_REJOIN.signal(());
                            }
                        }
                        self.menu_close();
                        return;
                    }
                    None if !(m::LIST_Y0..m::LIST_Y1).contains(&y) => {
                        self.menu_close();
                        return;
                    }
                    None => return,
                }
            }
            Menu::List => {
                let name = recv_name();
                let wifi = wifi_label();
                let r = rows(&self.cfg(), where_now(), &name, &wifi);
                match m::row_at(&r, self.m_scroll, x, y).map(|i| order(where_now())[i]) {
                    Some(RECV) => self.receivers_open(false),
                    Some(WIFI) => {
                        self.m_keep = self.m_scroll;
                        self.menu = Menu::Wifi;
                        self.m_scroll = 0;
                    }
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
                        // 1 restarts, 2 restarts into setup mode (the
                        // setup hotspot, like the 5 s hold).
                        if i >= 1 {
                            let edit = self.m_edit.take();
                            log::info!("menu: restarting{}", if i == 2 { " into setup mode" } else { "" });
                            shared::update_soon(
                                |s| {
                                    if let Some(p) = edit {
                                        p.write(s);
                                    }
                                    s.force_setup = i == 2;
                                },
                                true,
                            );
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
        // The receiver list fills in as it arrives.
        if self.menu == Menu::Receivers {
            let v = crate::radio::instances::version();
            if v != self.m_seen {
                self.m_seen = v;
                self.m_scroll = self.m_scroll.clamp(0, self.recv_max());
                self.m_dirty = true;
            }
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
                let name = recv_name();
                let wifi = wifi_label();
                m::list(fb, title, if at == 1 || at == 2 { ACCENT2 } else { ACCENT }, &rows(&s, at, &name, &wifi), self.m_scroll)
            }
            Menu::Receivers => {
                use core::fmt::Write as _;
                let first = recv_first(self.m_scroll);
                let cur = crate::net::Server::current();
                let n = recv_len();
                let texts: heapless::Vec<_, RECV_WIN> = (first..n.min(first + RECV_WIN)).map(|i| recv_row(i, &cur)).collect();
                let r: heapless::Vec<Row, RECV_WIN> =
                    texts.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (first + k > 0).then_some(v.as_str()) }).collect();
                let mut title: heapless::String<32> = heapless::String::new();
                let _ = title.push_str("R E C E I V E R S");
                let have = crate::radio::instances::count();
                if have > 0 {
                    let _ = write!(title, "   {have}");
                }
                m::list(fb, &title, ACCENT2, &r, self.m_scroll - recv_top(first))
            }
            Menu::Wifi => {
                let w = wifi_rows();
                let r: heapless::Vec<Row, { 2 + crate::settings::NETS }> =
                    w.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (k > 0).then_some(v.as_str()) }).collect();
                m::list(fb, "W I - F I", ACCENT, &r, self.m_scroll)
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
        let saved = shared::with_settings(|s| s.start_mode);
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
            shared::update_soon(|s| s.start_mode = mode, false);
        }
        radio::start(mode);
    }
}
