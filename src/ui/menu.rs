//! madpsy's menu on the UberSDR screen (the cog), the start-up chooser, the
//! screen saver and sleep (UberSDR Dial v1.10.4 `src/ui/menu.cpp`,
//! `screen_mode_select.cpp`; drawing in `view/src/uber_menu.rs`).
//!
//! A setting changes at once (a knob turn in a sheet too) and is saved to
//! flash when its sheet closes.

use crate::radio::receiver::owrx;
use dial_view::uber_menu::{self as m, Choice, Row};
use dial_view::uber_view::{ACCENT, ACCENT2, Bg};
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};

use super::Ui;
use crate::{
    display::{Frame, Panel},
    hw::{self, EVENTS, Event},
    meters,
    radio::{self, rig, uber},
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
    /// OWRX Receiver: the receiver's bands (OpenWebRX profiles).
    Bands,
    /// The Flex modes: the SmartLink account's radios.
    SlRadios,
    /// A group of rows (its item in [`ITEMS`]), opened from the list.
    Group(usize),
    /// A Radio value the knob changes (its item).
    Adjust(usize),
    /// The music player (`crate::media`).
    Music,
    /// The music player's track list.
    Tracks,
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

/// The first rows (BACK, SWITCH, SWITCH2, SWITCH3) switch the dial to the
/// four modes it is not in.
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
/// Every mode: the TX screen's two meter feeds (after Haptics).
const LP: usize = 18;
const SPE: usize = 19;
/// Receiver and Flex TRX: give the UberSDR slot / the Flex slice back
/// (after the switch rows). The knob connects again.
const DISCONNECT: usize = 20;
/// The fourth switch row (after SWITCH2).
const SWITCH3: usize = 21;
/// OWRX Receiver only: the receiver's bands (after "Choose receiver").
const BAND: usize = 22;
/// The Flex modes only: FlexRadio SmartLink (after the VPN row).
const SMARTLINK: usize = 23;
/// The Flex modes only: which SmartLink radio (after the SmartLink row).
const SL_RADIO: usize = 24;
/// Every mode: the firmware version, and updates over Wi-Fi (`crate::ota`)
/// (after the Wi-Fi row).
const FIRMWARE: usize = 25;
/// A group's first row: back to the list.
const UP: usize = 26;
/// The groups (rows that open a list of their own, see [`group`]).
const GRP_MODE: usize = 27;
const GRP_DISPLAY: usize = 28;
const GRP_SAVER: usize = 29;
const GRP_NET: usize = 30;
const GRP_METERS: usize = 31;
const GRP_RADIO: usize = 32;
/// The Radio group (the Flex modes): `radio::rig`.
const FILTER: usize = 33;
const RXANT: usize = 34;
const TXANT: usize = 35;
const AGC: usize = 36;
const NR: usize = 37;
const NB: usize = 38;
const ANF: usize = 39;
const WNB: usize = 40;
const RFPOW: usize = 41;
const TUNEPOW: usize = 42;
/// Every mode: the music player (after Mic test).
const MUSIC: usize = 43;
const N_ITEMS: usize = 44;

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
    ("\u{f0e7}", "LP-700 meter"),
    ("\u{f0e7}", "SPE amp"),
    ("\u{f1eb}", "Disconnect"),
    ("\u{f028}", "Receiver"),
    ("\u{f079}", "Band"),
    ("\u{f1eb}", "SmartLink"),
    ("\u{f095}", "SmartLink radio"),
    ("\u{f019}", "Firmware"),
    ("\u{f053}", "Back"),
    ("\u{f079}", "Switch mode"),
    ("\u{f06e}", "Display"),
    ("\u{f070}", "Saver and sleep"),
    ("\u{f1eb}", "Network"),
    ("\u{f0e7}", "TX meters"),
    ("\u{f013}", "Radio"),
    ("\u{f028}", "Filter width"),
    ("\u{f1eb}", "RX antenna"),
    ("\u{f1eb}", "TX antenna"),
    ("\u{f028}", "AGC"),
    ("\u{f028}", "NR  noise reduction"),
    ("\u{f028}", "NB  noise blanker"),
    ("\u{f028}", "ANF  auto notch"),
    ("\u{f028}", "WNB  wideband NB"),
    ("\u{f0e7}", "RF power"),
    ("\u{f0e7}", "Tune power"),
    ("\u{f001}", "Music player"),
];

/// A group's title over its list.
fn group_title(g: usize) -> &'static str {
    match g {
        GRP_MODE => "S W I T C H   M O D E",
        GRP_DISPLAY => "D I S P L A Y",
        GRP_SAVER => "S A V E R",
        GRP_NET => "N E T W O R K",
        GRP_METERS => "T X   M E T E R S",
        _ => "R A D I O",
    }
}

fn is_group(i: usize) -> bool {
    (GRP_MODE..=GRP_RADIO).contains(&i)
}

/// The Radio rows the knob adjusts on a screen of their own.
fn is_adjust(i: usize) -> bool {
    matches!(i, FILTER | NR | NB | ANF | WNB | RFPOW | TUNEPOW)
}

/// The Radio rows with a sheet of choices (from the radio).
fn is_rig_sheet(i: usize) -> bool {
    matches!(i, RXANT | TXANT | AGC)
}

/// The Flex modes (Controller, TRX).
fn flex(at: u8) -> bool {
    at == 0 || at == 3
}

/// A group's rows: Back, then its items.
fn group(g: usize, at: u8) -> heapless::Vec<usize, N_ITEMS> {
    let list: &[usize] = match g {
        GRP_MODE => &[BACK, SWITCH, SWITCH2, SWITCH3],
        GRP_DISPLAY => &[BG, SPEED, READOUT, BRIGHT, HAPTICS],
        GRP_SAVER => &[SAVER, SAVER_AFTER, OFF_AFTER, SLEEP],
        GRP_NET => &[WIFI, VPN, SMARTLINK, SL_RADIO],
        GRP_METERS => &[LP, SPE],
        GRP_RADIO => &[FILTER, RXANT, TXANT, AGC, NR, NB, ANF, WNB, RFPOW, TUNEPOW],
        _ => &[],
    };
    let mut v = heapless::Vec::new();
    let _ = v.push(UP);
    for &i in list {
        if g == GRP_NET && i != WIFI && !flex(at) {
            continue;
        }
        let _ = v.push(i);
    }
    v
}

/// The Radio rows' values (and the Radio row's summary).
fn rig_value(item: usize, r: &rig::Rig) -> heapless::String<24> {
    use core::fmt::Write as _;
    let mut t = heapless::String::new();
    let s = r.now();
    let watts = |w: Option<u8>| w.map_or(heapless::String::<8>::new(), |w| {
        let mut t = heapless::String::new();
        let _ = write!(t, "{w} W");
        t
    });
    let width = |s: &rig::SliceRig| {
        let w = (s.hi as i32 - s.lo as i32).max(0);
        let mut t: heapless::String<12> = heapless::String::new();
        let _ = if w < 1000 { write!(t, "{w} Hz") } else { write!(t, "{:.1} kHz", w as f32 / 1000.0) };
        t
    };
    let _ = match item {
        RFPOW => write!(t, "{}", watts(r.rf())),
        TUNEPOW => write!(t, "{}", watts(r.tune())),
        _ => {
            let Some(s) = s else {
                let _ = t.push_str("no slice yet");
                return t;
            };
            match item {
                FILTER => write!(t, "{}", width(&s)),
                RXANT => write!(t, "{}", rig::ant(&r.ants, s.rxant).unwrap_or("?")),
                TXANT => write!(t, "{}", rig::ant(&r.tx_ants, s.txant).unwrap_or("?")),
                AGC => write!(t, "{}", rig::AGC_NAMES.get(s.agc as usize).unwrap_or(&"?")),
                NR | NB | ANF | WNB => {
                    let d = s.dsp[item - NR];
                    if d.on { write!(t, "On, {}", d.level) } else { write!(t, "Off") }
                }
                _ => write!(t, "{}  {}  {}", width(&s), rig::ant(&r.ants, s.rxant).unwrap_or(""), watts(r.rf())),
            }
        }
    };
    t
}

/// A Radio sheet's choices: the radio's antennas, or the AGC modes.
fn rig_choices(item: usize) -> heapless::Vec<heapless::String<8>, 8> {
    rig::with(|r| {
        let list = match item {
            RXANT => r.ants.as_str(),
            TXANT => r.tx_ants.as_str(),
            _ => "Off,Slow,Med,Fast",
        };
        list.split(',').filter(|a| !a.is_empty()).map(|a| heapless::String::try_from(&a[..a.len().min(8)]).unwrap_or_default()).collect()
    })
}

fn rig_current(item: usize) -> Option<usize> {
    let s = rig::with(|r| r.now())?;
    let i = match item {
        RXANT => s.rxant,
        TXANT => s.txant,
        _ => s.agc,
    };
    (i != 255).then_some(i as usize)
}

/// On the air: the TX antenna and power stay as they are.
fn on_air() -> bool {
    radio::flex::ON_AIR.load(core::sync::atomic::Ordering::Relaxed)
}

fn tx_item(i: usize) -> bool {
    matches!(i, TXANT | RFPOW | TUNEPOW)
}

/// Choose `i` on a Radio sheet.
fn rig_choose(item: usize, i: usize) {
    if tx_item(item) && on_air() {
        return;
    }
    let i = i as u8;
    rig::apply(match item {
        RXANT => rig::Set::RxAnt(i),
        TXANT => rig::Set::TxAnt(i),
        _ => rig::Set::Agc(i),
    });
}

/// One knob step on an Adjust screen.
fn rig_step(item: usize, dir: i32) {
    if tx_item(item) && on_air() {
        return;
    }
    let (s, rf, tune, max) = rig::with(|r| (r.now(), r.rf(), r.tune(), r.max_power));
    match item {
        RFPOW | TUNEPOW => {
            let Some(w) = (if item == RFPOW { rf } else { tune }) else { return };
            // 1 W steps up to 10 W, then 5 W.
            let w = w as i32;
            let step = if w < 10 || (w == 10 && dir < 0) { 1 } else { 5 };
            let n = ((w + dir * step) / step * step).clamp(0, max as i32) as u8;
            if n as i32 != w {
                rig::apply(if item == RFPOW { rig::Set::RfPower(n) } else { rig::Set::TunePower(n) });
            }
        }
        _ => {
            let Some(s) = s else { return };
            match item {
                FILTER => {
                    let (lo, hi) = rig::filter_step(s.lo, s.hi, dir);
                    if (lo, hi) != (s.lo, s.hi) {
                        rig::apply(rig::Set::Filter(lo, hi));
                    }
                }
                _ => {
                    // Off below the bottom: the first step up turns it on
                    // at the level it had.
                    let k = (item - NR) as u8;
                    let d = s.dsp[k as usize];
                    if !d.on {
                        if dir > 0 {
                            rig::apply(rig::Set::DspOn(k, true));
                        }
                    } else if d.level == 0 && dir < 0 {
                        rig::apply(rig::Set::DspOn(k, false));
                    } else {
                        let l = (d.level as i32 + dir * 5).clamp(0, 100) as u8;
                        if l != d.level {
                            rig::apply(rig::Set::DspLevel(k, l));
                        }
                    }
                }
            }
        }
    }
}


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
        // Opening the sheet checks; it then offers what fits the answer.
        FIRMWARE => match crate::ota::state() {
            crate::ota::State::Available => &["Cancel", "Install"],
            s if crate::ota::busy() || s == crate::ota::State::Checking || s == crate::ota::State::Restarting => &["Close"],
            crate::ota::State::Failed | crate::ota::State::NotFound => &["Close", "Try\nagain"],
            _ => &["Close"],
        },
        VPN | SMARTLINK => &["Off", "Auto", "Always"],
        LP | SPE => &["On", "Off"],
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
        SMARTLINK => s.sl_mode.min(2) as usize,
        LP => !s.lp700_on as usize,
        SPE => !s.spe_on as usize,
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
        SMARTLINK => s.sl_mode = i as u8,
        LP => s.lp700_on = i == 0,
        SPE => s.spe_on = i == 0,
        _ => {}
    }
}

/// Where the menu is (a mode, as `radio::start` takes it).
fn where_now() -> u8 {
    radio::mode_now()
}

/// The modes in the order they are offered: Flex Controller, Flex TRX,
/// UberSDR Controller, UberSDR Receiver, OWRX Receiver.
pub(crate) const MODE_ORDER: [u8; 5] = [0, 3, 1, 2, 4];

/// A switch row: (icon, title, value, mode it starts). The four rows offer
/// the four modes the dial is not in, in [`MODE_ORDER`].
fn switch_row(item: usize, at: u8) -> (&'static str, &'static str, &'static str, u8) {
    let k = if item == SWITCH3 { 3 } else { item };
    let mode = MODE_ORDER.iter().copied().filter(|m| *m != at).nth(k).unwrap_or(0);
    match mode {
        0 => ("\u{f1eb}", "Flex Controller", "with AetherSDR", 0),
        3 => ("\u{f095}", "Flex TRX", "stand-alone", 3),
        1 => ("\u{f293}", "Uber Controller", "web page", 1),
        4 => ("\u{f028}", "OWRX Receiver", "OpenWebRX", 4),
        _ => ("\u{f028}", "Uber Receiver", "on Wi-Fi", 2),
    }
}

/// A receiver mode (Uber Receiver or OWRX Receiver).
fn receiving(at: u8) -> bool {
    at == 2 || at == 4
}

/// The top list's rows (groups open lists of their own, see [`group`]).
fn order(at: u8) -> heapless::Vec<usize, N_ITEMS> {
    let mut v = heapless::Vec::new();
    let mut add = |i| {
        let _ = v.push(i);
    };
    if receiving(at) {
        add(RECV);
    }
    if at == 4 {
        add(BAND);
    }
    if flex(at) {
        add(GRP_RADIO);
    }
    add(GRP_MODE);
    if receiving(at) || at == 3 {
        add(DISCONNECT);
    }
    add(GRP_DISPLAY);
    add(GRP_SAVER);
    add(if flex(at) { GRP_NET } else { WIFI });
    add(GRP_METERS);
    add(MIC);
    add(MUSIC);
    add(FIRMWARE);
    add(RESTART);
    add(CLOSE);
    v
}

/// The list; three of its rows switch the dial (see [`switch_row`]).
/// `recv` = the receiver in use, for the "Choose receiver" row.
#[allow(clippy::too_many_arguments)]
fn rows<'a>(
    items: &[usize],
    s: &Prefs,
    at: u8,
    recv: &'a str,
    wifi: &'a str,
    band: &'a str,
    slr: &'a str,
    fw: &'a str,
    music: &'a str,
    rigv: &'a [(usize, heapless::String<24>)],
) -> heapless::Vec<Row<'a>, N_ITEMS> {
    items
        .iter()
        .copied()
        .map(|i| {
            if i <= SWITCH2 || i == SWITCH3 {
                let (icon, title, value, _) = switch_row(i, at);
                return Row { icon, title, value: Some(value) };
            }
            Row {
                icon: ITEMS[i].0,
                title: ITEMS[i].1,
                value: match i {
                    CLOSE | UP => None,
                    GRP_MODE => MODE_NAMES.get(at as usize).copied(),
                    GRP_DISPLAY => Some("background, brightness"),
                    GRP_SAVER => Some("dim, off and sleep"),
                    GRP_NET => Some(wifi),
                    GRP_METERS => Some("LP-700 and SPE"),
                    _ if is_group(i) || is_adjust(i) || is_rig_sheet(i) => rigv.iter().find(|r| r.0 == i).map(|r| r.1.as_str()),
                    RESTART => Some("choose the mode"),
                    MIC => Some("level and playback"),
                    MUSIC => Some(music),
                    DISCONNECT if at == 3 => Some("free the slice"),
                    DISCONNECT => Some("free the slot"),
                    RECV => Some(recv),
                    BAND => Some(band),
                    WIFI => Some(wifi),
                    SL_RADIO => Some(slr),
                    FIRMWARE => Some(fw),
                    _ => current(i, s).map(|c| choices(i)[c]),
                },
            }
        })
        .collect()
}

/// The Music player row's value: what plays, else what it plays.
fn music_label() -> heapless::String<48> {
    use crate::media::{self, State};
    let mut s: heapless::String<48> = heapless::String::new();
    let lead = match media::state() {
        State::Playing => "playing: ",
        State::Paused => "paused: ",
        _ => {
            let _ = s.push_str("MP3 and WAV from microSD");
            return s;
        }
    };
    let _ = s.push_str(lead);
    if let Some(n) = media::current().and_then(media::name) {
        for c in track_title(&n).chars() {
            if s.push(c).is_err() {
                break;
            }
        }
    }
    s
}

/// Rows of the track list drawn at once.
const TRACKS_WIN: usize = 2 * m::SIDE + 1;

/// The track list's rows on screen: (first, how many). The whole list when
/// it fits (it then goes round), else a window around `sel`.
fn tracks_window(sel: usize, n: usize) -> (usize, usize) {
    if n <= TRACKS_WIN {
        (0, n)
    } else {
        let first = sel.saturating_sub(m::SIDE);
        (first, (n - first).min(TRACKS_WIN))
    }
}

/// A file name without its extension, as the player shows it.
fn track_title(n: &str) -> &str {
    match n.rsplit_once('.') {
        Some((t, e)) if e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("wav") => t,
        _ => n,
    }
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

/// The SmartLink radio list's rows: Back, then the account's radios (or one
/// row saying why there are none). (title, value)
fn sl_rows() -> heapless::Vec<(heapless::String<24>, heapless::String<40>), { 1 + crate::smartlink::MAX_RADIOS }> {
    use core::fmt::Write as _;
    use crate::smartlink as sl;
    let pick = shared::with_settings(|s| s.sl_radio.clone());
    let on = sl::current();
    let mut v = heapless::Vec::new();
    let mut t: heapless::String<24> = heapless::String::new();
    let _ = t.push_str("Back");
    let _ = v.push((t, heapless::String::new()));
    let list = sl::radios();
    if list.is_empty() {
        let mut t: heapless::String<24> = heapless::String::new();
        let mut val: heapless::String<40> = heapless::String::new();
        match sl::list_state() {
            3 => {
                let _ = t.push_str("No list");
                let _ = val.push_str(sl::why().trim_start_matches("SmartLink: "));
            }
            _ => {
                let _ = t.push_str("Asking SmartLink");
                let _ = val.push_str("signing in");
            }
        }
        let _ = v.push((t, val));
    }
    // The chosen one says "in use", as the Wi-Fi list does; the value is
    // the model, "connected" while a SmartLink session is on it, and the
    // server's status when the radio isn't simply available.
    for e in list.iter() {
        let mut t: heapless::String<24> = heapless::String::new();
        let _ = t.push_str(&e.name);
        let chosen = e.name.eq_ignore_ascii_case(pick.trim());
        if chosen {
            let _ = t.push_str("\tin use");
        }
        let mut val: heapless::String<40> = heapless::String::new();
        let st = e.status.as_str();
        let _ = match (chosen && !on.is_empty(), st.eq_ignore_ascii_case("available")) {
            (true, _) => write!(val, "{}, connected", e.model),
            (false, true) => write!(val, "{}", e.model),
            (false, false) => write!(val, "{}, {}", e.model, st),
        };
        let _ = v.push((t, val));
    }
    v
}

/// The SmartLink radio row in use now.
fn sl_sel() -> i32 {
    let pick = shared::with_settings(|s| s.sl_radio.clone());
    crate::smartlink::radios().iter().position(|e| e.name.eq_ignore_ascii_case(pick.trim())).map_or(0, |k| k as i32 + 1)
}

/// The receiver in use, as the menu names it.
fn recv_name() -> heapless::String<64> {
    let owrx = crate::radio::receiver::OWRX.load(core::sync::atomic::Ordering::Relaxed);
    let srv = shared::with_settings(|s| if owrx { s.owrx_server.clone() } else { s.uber_server.clone() });
    let mut s = heapless::String::new();
    if srv.trim().is_empty() {
        let _ = s.push_str(&crate::name::home());
    } else if owrx {
        let _ = s.push_str(&crate::net::Server::parse_owrx(&srv).host);
    } else {
        // UberSDR's own names are "<call>.tunnel.ubersdr.org": the call says it.
        let host = crate::net::Server::parse(&srv).host;
        let _ = s.push_str(host.strip_suffix(".ubersdr.org").and_then(|h| h.rsplit_once('.')).map_or(host.as_str(), |(call, _)| call));
    }
    s
}

/// The Wi-Fi list's row in use now: Auto, or the chosen network.
fn wifi_sel() -> i32 {
    let w = wifi_rows();
    let pick = shared::with_settings(|s| s.wifi_pick.clone());
    if pick.is_empty() {
        return 1;
    }
    w.iter().position(|r| r.1.split('\t').next() == Some(pick.as_str())).unwrap_or(1) as i32
}

/// Rows of the receiver list before the public ones: Back, home.
const RECV_HEAD: usize = 2;
/// The most rows of it on the screen at once (the band and three each side).
const RECV_WIN: usize = 2 * m::SIDE + 1;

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
            let _ = title.push_str(&crate::name::home());
            let home = if crate::radio::receiver::OWRX.load(core::sync::atomic::Ordering::Relaxed) {
                crate::net::Server::parse_owrx("")
            } else {
                crate::net::Server::parse("")
            };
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
                } else if r.owrx {
                    // An OpenWebRX list gives no free places.
                    Ok(())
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
    sl_mode: u8,
    lp700_on: bool,
    spe_on: bool,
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
            sl_mode: s.sl_mode,
            lp700_on: s.lp700_on,
            spe_on: s.spe_on,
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
        s.sl_mode = self.sl_mode;
        s.lp700_on = self.lp700_on;
        s.spe_on = self.spe_on;
    }
}

const TITLE: &str = "C O N T R O L L E R";
const TITLE_RX: &str = "R E C E I V E R";
const TITLE_TRX: &str = "F L E X   T R X";
const TITLE_OWRX: &str = "O P E N W E B R X";
const MODE_NAMES: [&str; 5] = ["Flex Controller", "UberSDR Controller", "UberSDR Receiver", "Flex TRX", "OWRX Receiver"];
/// The start-up choices, in [`MODE_ORDER`] (madpsy's screen_mode_select,
/// plus the Flex's two).
pub(crate) const CHOICES: [Choice<'static>; 5] = [
    Choice { icon: "\u{f1eb}", title: "CONTROLLER", sub: "Flex", colour: ACCENT },
    Choice { icon: "\u{f095}", title: "TRX", sub: "Flex", colour: ACCENT },
    Choice { icon: "\u{f293}", title: "CONTROLLER", sub: "UberSDR", colour: ACCENT2 },
    Choice { icon: "\u{f028}", title: "RECEIVER", sub: "UberSDR", colour: ACCENT2 },
    Choice { icon: "\u{f028}", title: "RECEIVER", sub: "OWRX", colour: ACCENT2 },
];
const TITLE_FLEX: &str = "S E T T I N G S";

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
        meters::LP_ON.store(s.lp700_on, core::sync::atomic::Ordering::Relaxed);
        meters::SPE_ON.store(s.spe_on, core::sync::atomic::Ordering::Relaxed);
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
        self.m_up = 0;
        self.m_sel = 0;
        self.m_dirty = true;
    }

    pub(super) fn menu_close(&mut self) {
        crate::mic::TESTING.store(false, core::sync::atomic::Ordering::Relaxed);
        self.commit();
        self.menu = Menu::Off;
        self.u_full = true;
    }

    /// The receiver list, from the menu or (`auto`) because the receiver
    /// in use could not be reached. Fetches the public list if there is
    /// none. The band starts on the receiver in use.
    pub(super) fn receivers_open(&mut self, auto: bool) {
        use crate::radio::instances::{self as inst, State};
        // None yet, or the other mode's list: fetch this mode's.
        if inst::state() != State::Fetching && (inst::state() != State::Ready || !inst::for_mode()) {
            inst::fetch();
        }
        self.m_keep = self.m_sel;
        self.m_up = 0;
        self.menu = Menu::Receivers;
        self.m_auto = auto;
        let cur = crate::net::Server::current();
        self.m_sel = (0..inst::count())
            .find(|&i| inst::get(i).is_some_and(|r| crate::net::Server::parse(&r.url) == cur))
            .map_or(1, |i| (i + RECV_HEAD) as i32);
        self.m_dirty = true;
    }

    /// The receiver list was opened because the receiver was not reached.
    pub(super) fn receivers_offer(&mut self) {
        if crate::radio::instances::OFFER.swap(false, core::sync::atomic::Ordering::Relaxed)
            && self.menu == Menu::Off
            && receiving(where_now())
        {
            log::info!("menu: receiver not reached, offering the list");
            self.receivers_open(true);
        }
    }

    /// The rows of the top list or the group on the screen.
    fn items(&self) -> heapless::Vec<usize, N_ITEMS> {
        match self.menu {
            Menu::Group(g) => group(g, where_now()),
            _ => order(where_now()),
        }
    }

    /// Where Back goes from a sheet or a list opened from a row: the group
    /// the row is in, or the top list.
    fn parent(&self) -> Menu {
        if self.m_up != 0 { Menu::Group(self.m_up) } else { Menu::List }
    }

    /// Back to the list the row was in, on that row.
    fn back(&mut self) {
        self.menu = self.parent();
        self.m_sel = self.m_keep;
    }

    /// Rows in the list on the screen now (a roller).
    fn menu_len(&self) -> usize {
        match self.menu {
            Menu::List | Menu::Group(_) => self.items().len(),
            Menu::Receivers => recv_len(),
            Menu::Wifi => wifi_rows().len(),
            Menu::SlRadios => sl_rows().len(),
            // With no bands yet, one row says so.
            Menu::Bands => 1 + owrx::bands().len().max(1),
            Menu::Tracks => crate::media::count(),
            _ => 0,
        }
    }

    /// Move the roller's band `by` rows.
    fn menu_move(&mut self, by: i32) {
        let n = self.menu_len() as i32;
        if n > 0 {
            self.m_sel = (self.m_sel + by).clamp(0, n - 1);
        }
    }

    pub(super) fn menu_knob(&mut self, dir: i32) {
        match self.menu {
            Menu::Off | Menu::Mic => return,
            // The player: the knob is the volume.
            Menu::Music => {
                let v = (crate::media::volume() as i32 + dir * 2).clamp(0, 100) as u32;
                crate::media::set_volume(v);
            }
            // The knob goes round: past the last row to the first.
            Menu::List | Menu::Group(_) | Menu::Receivers | Menu::Wifi | Menu::Bands | Menu::SlRadios | Menu::Tracks => {
                let n = self.menu_len() as i32;
                if n > 0 {
                    self.m_sel = (self.m_sel + dir).rem_euclid(n);
                }
            }
            Menu::Adjust(item) => rig_step(item, dir),
            Menu::Sheet(item) if is_rig_sheet(item) => {
                let n = rig_choices(item).len() as i32;
                if let Some(cur) = rig_current(item) {
                    let next = (cur as i32 + dir).clamp(0, n - 1) as usize;
                    if next != cur {
                        rig_choose(item, next);
                    }
                }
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

    /// A swipe moves the band a row per finger's row height; dragging
    /// down brings the rows above into it.
    pub(super) fn menu_swipe(&mut self, dy: i32) {
        if matches!(self.menu, Menu::List | Menu::Group(_) | Menu::Receivers | Menu::Wifi | Menu::Bands | Menu::SlRadios | Menu::Tracks) {
            let rows = (dy + dy.signum() * 13) / 26;
            self.menu_move(-rows);
            self.m_dirty = true;
        }
    }

    pub(super) fn menu_tap(&mut self, x: i32, y: i32) {
        log::info!("menu: tap {x},{y} in {:?} (row {})", self.menu, self.m_sel);
        match self.menu {
            Menu::Off => return,
            Menu::Music => {
                use crate::media::{self, Cmd, State};
                match m::music_hit(x, y) {
                    m::MusicHit::Play => media::send(Cmd::Toggle),
                    m::MusicHit::Prev => media::send(Cmd::Prev),
                    m::MusicHit::Next => media::send(Cmd::Next),
                    m::MusicHit::Name => match media::state() {
                        // Nothing to list: look at the card again.
                        State::NoCard | State::Empty | State::Idle => media::send(Cmd::Scan),
                        State::Scanning => return,
                        _ => {
                            self.menu = Menu::Tracks;
                            self.m_sel = media::current().unwrap_or(0) as i32;
                        }
                    },
                    m::MusicHit::Back => self.back(),
                    m::MusicHit::Nothing => return,
                }
            }
            Menu::Tracks => {
                let sel = self.m_sel.max(0) as usize;
                let n = self.menu_len();
                // As drawn: the whole list goes round when it fits, else a window.
                let (first, shown) = tracks_window(sel, n);
                match m::roller_hit(sel, n, x, y, m::looped(first, shown, n)) {
                    m::Hit::Row(i) if i != sel => self.m_sel = i as i32,
                    m::Hit::Row(_) | m::Hit::Action => {
                        crate::media::send(crate::media::Cmd::Play(sel));
                        self.menu = Menu::Music;
                    }
                    m::Hit::Outside => self.menu = Menu::Music,
                    m::Hit::Nothing => return,
                }
            }
            Menu::List | Menu::Group(_) | Menu::Receivers | Menu::Wifi | Menu::Bands | Menu::SlRadios => {
                let sel = self.m_sel.max(0) as usize;
                let n = self.menu_len();
                // The receiver list is drawn a window at a time: no loop.
                let looped = self.menu != Menu::Receivers && n > 2 * m::SIDE;
                match m::roller_hit(sel, n, x, y, looped) {
                    // Another row: the band goes to it.
                    m::Hit::Row(i) if i != sel => self.m_sel = i as i32,
                    m::Hit::Row(_) | m::Hit::Action => {
                        if !self.menu_do(sel) {
                            return;
                        }
                    }
                    // The title: up from a group, else back to the screen
                    // under the menu.
                    m::Hit::Outside if matches!(self.menu, Menu::Group(_)) => {
                        self.menu = Menu::List;
                        self.m_sel = self.m_top;
                        self.m_up = 0;
                    }
                    m::Hit::Outside => {
                        self.menu_close();
                        return;
                    }
                    m::Hit::Nothing => return,
                }
            }
            Menu::Mic => {
                let (bx, by, br) = m::BACK;
                let (cx, cy, size) = m::MIC_BTN;
                if (x - bx).pow(2) + (y - by).pow(2) <= (br + 12).pow(2) || y > by + br {
                    crate::mic::TESTING.store(false, core::sync::atomic::Ordering::Relaxed);
                    self.menu = self.parent();
                } else if (x - cx).pow(2) + (y - cy).pow(2) <= (size / 2 + 10).pow(2) {
                    crate::mic::RECORD.signal(());
                } else {
                    return;
                }
            }
            // Anywhere: done.
            Menu::Adjust(_) => self.menu = self.parent(),
            Menu::Sheet(item) if is_rig_sheet(item) => {
                let (bx, by, br) = m::BACK;
                let hit = m::sheet_buttons(rig_choices(item).len())
                    .iter()
                    .position(|(cx, cy, size)| (x - cx).pow(2) + (y - cy).pow(2) <= (size / 2).pow(2));
                if let Some(i) = hit {
                    rig_choose(item, i);
                } else if (x - bx).pow(2) + (y - by).pow(2) > (br + 8).pow(2) {
                    return;
                }
                self.menu = self.parent();
            }
            Menu::Sheet(item) => {
                let (bx, by, br) = m::BACK;
                if (x - bx).pow(2) + (y - by).pow(2) <= (br + 8).pow(2) {
                    self.commit();
                    self.menu = self.parent();
                } else if let Some(i) = m::sheet_buttons(choices(item).len())
                    .iter()
                    .position(|(cx, cy, size)| (x - cx).pow(2) + (y - cy).pow(2) <= (size / 2).pow(2))
                {
                    if item == FIRMWARE {
                        // Install and Try again keep the sheet up: it shows
                        // the progress and the answer.
                        match choices(FIRMWARE).get(i) {
                            Some(&"Install") => {
                                crate::ota::install();
                                self.m_dirty = true;
                                return;
                            }
                            Some(&"Try\nagain") => {
                                crate::ota::check();
                                self.m_dirty = true;
                                return;
                            }
                            _ => {}
                        }
                    } else if item == RESTART {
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
                    self.menu = self.parent();
                } else {
                    return;
                }
            }
        }
        self.m_dirty = true;
    }

    /// Do row `i` of the list on the screen (the band's, or the pill).
    /// False when the menu closed (nothing more to draw).
    fn menu_do(&mut self, i: usize) -> bool {
        match self.menu {
            Menu::Receivers => {
                use crate::radio::instances as inst;
                let n = recv_len();
                match i {
                    0 => {
                        if self.m_auto {
                            self.menu_close();
                            return false;
                        }
                        self.back();
                    }
                    1 => {
                        inst::choose("");
                        self.menu_close();
                        return false;
                    }
                    _ if i == n - 1 => {
                        if inst::state() != inst::State::Fetching {
                            inst::fetch();
                            self.m_sel = 1;
                        }
                    }
                    _ => {
                        if let Some(rx) = inst::get(i - RECV_HEAD) {
                            inst::choose(&rx.url);
                            self.menu_close();
                            return false;
                        }
                    }
                }
            }
            Menu::Bands => {
                if i == 0 {
                    self.back();
                    return true;
                }
                // Locked (someone else listening) or the band in use: stay.
                let b = owrx::bands();
                match b.get(i - 1) {
                    Some((name, false)) if owrx::may_switch() => {
                        log::info!("menu: band {name}");
                        owrx::pick(i - 1);
                        self.menu_close();
                        return false;
                    }
                    _ => return true,
                }
            }
            Menu::SlRadios => {
                if i == 0 {
                    self.back();
                    return true;
                }
                // A radio by its name (the row saying why there are none:
                // ask again).
                let list = crate::smartlink::radios();
                let Some(e) = list.get(i - 1) else {
                    crate::smartlink::fetch();
                    return true;
                };
                let name = e.name.clone();
                let edit = self.m_edit.take();
                let changed = shared::with_settings(|s| !s.sl_radio.eq_ignore_ascii_case(name.trim()));
                if edit.is_some() || changed {
                    shared::update_soon(
                        move |s| {
                            if let Some(p) = edit {
                                p.write(s);
                            }
                            s.sl_radio = name;
                        },
                        false,
                    );
                }
                if changed {
                    log::info!("menu: SmartLink radio {}", e.name.as_str());
                }
                self.menu_close();
                return false;
            }
            Menu::Wifi => {
                if i == 0 {
                    self.back();
                    return true;
                }
                // Auto (row 1) or a network by its name.
                let w = wifi_rows();
                let pick = if i == 1 { "" } else { w.get(i).map_or("", |r| r.1.split('\t').next().unwrap_or("")) };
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
                return false;
            }
            Menu::List | Menu::Group(_) => match self.items().get(i).copied() {
                Some(UP) => {
                    self.menu = Menu::List;
                    self.m_sel = self.m_top;
                    self.m_up = 0;
                }
                Some(g) if is_group(g) => {
                    self.m_top = self.m_sel;
                    self.m_up = g;
                    self.menu = Menu::Group(g);
                    self.m_sel = 1;
                }
                // Not until the radio has said what it has.
                Some(item) if is_adjust(item) || is_rig_sheet(item) => {
                    let known = rig::with(|r| match item {
                        RFPOW => r.rfpower.is_some(),
                        TUNEPOW => r.tunepower.is_some(),
                        _ => r.now().is_some(),
                    });
                    if known {
                        self.m_keep = self.m_sel;
                        self.menu = if is_adjust(item) { Menu::Adjust(item) } else { Menu::Sheet(item) };
                    }
                }
                Some(RECV) => self.receivers_open(false),
                Some(BAND) => {
                    self.m_keep = self.m_sel;
                    self.menu = Menu::Bands;
                    self.m_sel = owrx::bands().iter().position(|b| b.1).map_or(0, |k| k as i32 + 1);
                }
                Some(WIFI) => {
                    self.m_keep = self.m_sel;
                    self.menu = Menu::Wifi;
                    self.m_sel = wifi_sel();
                }
                Some(SL_RADIO) => {
                    self.m_keep = self.m_sel;
                    self.menu = Menu::SlRadios;
                    // The session's own sign-in fills the list: ask the
                    // server only when none is known. A second sign-in
                    // while connected left too little heap for the switch
                    // (a panic, 2026-12-01). The "none" row asks again.
                    if crate::smartlink::radios().is_empty() {
                        crate::smartlink::fetch();
                    }
                    self.m_sel = sl_sel();
                }
                Some(item @ (BACK | SWITCH | SWITCH2 | SWITCH3)) => {
                    let mode = switch_row(item, where_now()).3;
                    log::info!("menu: switch to {}", MODE_NAMES[mode as usize]);
                    self.menu_close();
                    radio::start(mode);
                    return false;
                }
                Some(CLOSE) | None => {
                    self.menu_close();
                    return false;
                }
                Some(DISCONNECT) => {
                    log::info!("menu: disconnect");
                    self.menu_close();
                    radio::release(true);
                    return false;
                }
                Some(MIC) => {
                    crate::mic::TESTING.store(true, core::sync::atomic::Ordering::Relaxed);
                    self.menu = Menu::Mic;
                }
                Some(MUSIC) => {
                    use crate::media::{self, State};
                    // Read the card's list, unless a track is in hand.
                    if !matches!(media::state(), State::Playing | State::Paused | State::Stopped | State::Scanning) {
                        media::send(media::Cmd::Scan);
                    }
                    self.m_keep = self.m_sel;
                    self.menu = Menu::Music;
                }
                Some(FIRMWARE) => {
                    // Straight to the answer: check on opening (unless an
                    // update is already on offer or under way).
                    use crate::ota::State;
                    if !matches!(crate::ota::state(), State::Available | State::Downloading | State::Receiving | State::Restarting) {
                        crate::ota::check();
                    }
                    self.menu = Menu::Sheet(FIRMWARE);
                }
                Some(item) => {
                    self.m_keep = self.m_sel;
                    self.menu = Menu::Sheet(item);
                }
            },
            _ => {}
        }
        true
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
        // The SmartLink radio list too.
        if self.menu == Menu::SlRadios {
            let v = crate::smartlink::version();
            if v != self.m_seen {
                self.m_seen = v;
                self.m_dirty = true;
            }
        }
        // The Firmware row's progress (a check, a download, an upload).
        if matches!(self.menu, Menu::List | Menu::Sheet(FIRMWARE)) {
            let v = crate::ota::seen();
            if v != self.m_ota {
                self.m_ota = v;
                self.m_dirty = true;
            }
        }
        // The Radio values follow the radio.
        if matches!(self.menu, Menu::Group(GRP_RADIO) | Menu::Adjust(_)) || matches!(self.menu, Menu::Sheet(i) if is_rig_sheet(i)) {
            let v = rig::version();
            if v != self.m_seen {
                self.m_seen = v;
                self.m_dirty = true;
            }
        }
        // The music player moves on its own (and the menu's row says what plays).
        if matches!(self.menu, Menu::Music | Menu::Tracks | Menu::List) {
            let v = crate::media::version();
            if v != self.m_music {
                self.m_music = v;
                self.m_dirty = true;
            }
        }
        // The receiver list fills in as it arrives.
        if self.menu == Menu::Receivers {
            let v = crate::radio::instances::version();
            if v != self.m_seen {
                self.m_seen = v;
                self.m_dirty = true;
            }
        }
        if !self.m_dirty {
            return (0, 0);
        }
        self.m_dirty = false;
        // The list may have shrunk under the band.
        self.menu_move(0);
        let sel = self.m_sel.max(0) as usize;
        let s = self.cfg();
        match self.menu {
            Menu::Off => return (0, 0),
            Menu::List | Menu::Group(_) => {
                let at = where_now();
                let title = match self.menu {
                    Menu::Group(g) => group_title(g),
                    _ => [TITLE_FLEX, TITLE, TITLE_RX, TITLE_TRX, TITLE_OWRX][at as usize],
                };
                let items = self.items();
                let rigv: heapless::Vec<(usize, heapless::String<24>), 12> = rig::with(|r| {
                    items.iter().filter(|&&i| i == GRP_RADIO || is_adjust(i) || is_rig_sheet(i)).map(|&i| (i, rig_value(i, r))).collect()
                });
                let name = recv_name();
                let wifi = wifi_label();
                let mut band = owrx::band_now();
                if band.is_empty() {
                    let _ = band.push_str("not heard yet");
                }
                let slr = shared::with_settings(|s| s.sl_radio.clone());
                let fw = crate::ota::label();
                let music = music_label();
                let r = rows(&items, &s, at, &name, &wifi, &band, &slr, &fw, &music, &rigv);
                let action = match items.get(sel).copied() {
                    Some(UP) => "BACK",
                    Some(BACK | SWITCH | SWITCH2 | SWITCH3) => "SWITCH",
                    Some(i) if is_adjust(i) && tx_item(i) && on_air() => "ON AIR",
                    Some(i) if is_adjust(i) => "ADJUST",
                    Some(CLOSE) => "CLOSE",
                    Some(DISCONNECT) => "FREE",
                    _ => "OPEN",
                };
                m::roller(fb, title, if matches!(at, 1 | 2 | 4) { ACCENT2 } else { ACCENT }, &r, 0, sel, r.len(), action)
            }
            Menu::Music => {
                use crate::media::{self, State};
                let st = match media::state() {
                    State::Idle | State::Scanning => m::MusicState::Scanning,
                    State::NoCard => m::MusicState::NoCard,
                    State::Empty => m::MusicState::Empty,
                    State::Stopped => m::MusicState::Stopped,
                    State::Playing => m::MusicState::Playing,
                    State::Paused => m::MusicState::Paused,
                };
                let n = media::count();
                let cur = media::current();
                let name = cur.and_then(media::name).or_else(|| (n > 0).then(|| media::name(0)).flatten()).unwrap_or_default();
                let note = media::note();
                let mut sub: heapless::String<40> = heapless::String::new();
                {
                    use core::fmt::Write as _;
                    if !note.is_empty() && !matches!(st, m::MusicState::NoCard | m::MusicState::Empty) {
                        let _ = sub.push_str(&note);
                    } else if matches!(st, m::MusicState::NoCard | m::MusicState::Empty) {
                        let _ = sub.push_str("tap to look again");
                    } else if n > 0 {
                        let _ = write!(sub, "{} of {n}", cur.unwrap_or(0) + 1);
                    }
                }
                let (pos, len) = media::position();
                m::music(fb, &m::MusicView { state: st, track: track_title(&name), sub: &sub, pos_ms: pos, len_ms: len, volume: media::volume() });
            }
            Menu::Tracks => {
                use core::fmt::Write as _;
                let n = crate::media::count();
                let (first, shown) = tracks_window(sel, n);
                let names: heapless::Vec<heapless::String<{ crate::media::NAME }>, TRACKS_WIN> =
                    (first..first + shown).filter_map(crate::media::name).collect();
                let r: heapless::Vec<Row, TRACKS_WIN> = names.iter().map(|t| Row { icon: "\u{f001}", title: track_title(t), value: None }).collect();
                let mut title: heapless::String<32> = heapless::String::new();
                let _ = write!(title, "T R A C K S   {n}");
                m::roller(fb, &title, ACCENT2, &r, first, sel, n, "\u{f04b}  PLAY")
            }
            Menu::Receivers => {
                use core::fmt::Write as _;
                let n = recv_len();
                let first = sel.saturating_sub(m::SIDE);
                let cur = crate::net::Server::current();
                let texts: heapless::Vec<_, RECV_WIN> = (first..n.min(first + RECV_WIN)).map(|i| recv_row(i, &cur)).collect();
                let r: heapless::Vec<Row, RECV_WIN> =
                    texts.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (first + k > 0).then_some(v.as_str()) }).collect();
                let mut title: heapless::String<32> = heapless::String::new();
                let _ = title.push_str("R E C E I V E R S");
                let have = crate::radio::instances::count();
                if have > 0 {
                    let _ = write!(title, "   {have}");
                }
                let action = match sel {
                    0 => "BACK",
                    _ if sel == n - 1 => "REFRESH",
                    _ => "\u{f04b}  LISTEN",
                };
                m::roller(fb, &title, ACCENT2, &r, first, sel, n, action)
            }
            Menu::Bands => {
                use core::fmt::Write as _;
                let b = owrx::bands();
                let free = owrx::may_switch();
                let others = owrx::CLIENTS.load(core::sync::atomic::Ordering::Relaxed).saturating_sub(1);
                // What each row says under its name.
                let mut locked: heapless::String<40> = heapless::String::new();
                let _ = write!(locked, "{others} others listening");
                let titles: heapless::Vec<heapless::String<40>, 16> = b
                    .iter()
                    .map(|(n, now)| {
                        let mut t: heapless::String<40> = heapless::String::new();
                        let _ = t.push_str(n);
                        if *now {
                            let _ = t.push_str("\tin use");
                        }
                        t
                    })
                    .collect();
                let mut r: heapless::Vec<Row, 17> = heapless::Vec::new();
                let _ = r.push(Row { icon: "\u{f053}", title: "Back", value: None });
                for (k, t) in titles.iter().enumerate() {
                    let value = if b[k].1 {
                        "the band now"
                    } else if free {
                        "moves the SDR"
                    } else {
                        locked.as_str()
                    };
                    let _ = r.push(Row { icon: "\u{f079}", title: t, value: Some(value) });
                }
                // Not connected yet, or a receiver that lists none.
                if b.is_empty() {
                    let _ = r.push(Row { icon: "\u{f071}", title: "No bands yet", value: Some("not connected to a receiver") });
                }
                let action = match b.get(sel.wrapping_sub(1)) {
                    _ if sel == 0 => "BACK",
                    Some((_, true)) => "IN USE",
                    Some(_) if free => "SWITCH",
                    None => "WAIT",
                    _ => "LOCKED",
                };
                m::roller(fb, "B A N D S", ACCENT2, &r, 0, sel, r.len(), action)
            }
            Menu::SlRadios => {
                let w = sl_rows();
                let empty = crate::smartlink::radios().is_empty();
                let r: heapless::Vec<Row, { 1 + crate::smartlink::MAX_RADIOS }> = w
                    .iter()
                    .enumerate()
                    .map(|(k, (t, v))| Row {
                        icon: if k == 0 { "\u{f053}" } else if empty { "\u{f071}" } else { "\u{f095}" },
                        title: t,
                        value: (k > 0).then_some(v.as_str()),
                    })
                    .collect();
                let action = match sel {
                    0 => "BACK",
                    _ if empty => if crate::smartlink::list_state() == 3 { "RETRY" } else { "WAIT" },
                    _ => "USE",
                };
                m::roller(fb, "S M A R T L I N K", ACCENT, &r, 0, sel, r.len(), action)
            }
            Menu::Wifi => {
                let w = wifi_rows();
                let r: heapless::Vec<Row, { 2 + crate::settings::NETS }> =
                    w.iter().enumerate().map(|(k, (icon, t, v))| Row { icon, title: t, value: (k > 0).then_some(v.as_str()) }).collect();
                m::roller(fb, "W I - F I", ACCENT, &r, 0, sel, r.len(), if sel == 0 { "BACK" } else { "JOIN" })
            }
            Menu::Sheet(i) if is_rig_sheet(i) => {
                let c = rig_choices(i);
                let names: heapless::Vec<&str, 8> = c.iter().map(|s| s.as_str()).collect();
                m::sheet(fb, ITEMS[i].1, ACCENT2, &names, rig_current(i));
            }
            Menu::Adjust(i) => {
                use core::fmt::Write as _;
                let (r, value) = rig::with(|r| (r.now(), rig_value(i, r)));
                let (rf, tune, max) = rig::with(|r| (r.rf(), r.tune(), r.max_power));
                let mut sub: heapless::String<40> = heapless::String::new();
                let frac = match i {
                    RFPOW | TUNEPOW => {
                        let _ = write!(sub, "0 to {max} W");
                        (if i == RFPOW { rf } else { tune }).unwrap_or(0) as f32 / max as f32
                    }
                    FILTER => {
                        let s = r.unwrap_or_default();
                        let _ = write!(sub, "{} to {} Hz", s.lo, s.hi);
                        (s.hi as f32 - s.lo as f32) / 6000.0
                    }
                    _ => {
                        let d = r.map(|s| s.dsp[i - NR]).unwrap_or_default();
                        let _ = sub.push_str(if d.on { "down past 0: Off" } else { "turn up: On" });
                        if d.on { d.level as f32 / 100.0 } else { 0.0 }
                    }
                };
                // A red line when the change can't happen, or needs care.
                let mt = meters::snapshot();
                let note = if tx_item(i) && on_air() {
                    Some("on the air")
                } else if matches!(i, RFPOW | TUNEPOW) && meters::spe_live(&mt) && mt.oper {
                    Some("SPE in OPERATE")
                } else {
                    None
                };
                m::adjust(fb, ITEMS[i].1, &value, &sub, frac, note);
            }
            Menu::Sheet(RESTART) => m::sheet(fb, "Restart?", ACCENT2, choices(RESTART), None),
            Menu::Sheet(FIRMWARE) => m::sheet(fb, &crate::ota::title(), ACCENT2, choices(FIRMWARE), None),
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
        // "A page connected" is the UberSDR page (Controller): Receiver
        // mode sets `connected` itself, and kept the dial awake for ever.
        let page = uber::state().connected && !radio::receiver_on();
        if self.sv.3 > 0 && idle >= sleep && !page && !self.sleeping {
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
                m::chooser(fb, &crate::name::label(), &list, sel);
                panel.flush(fb);
                drawn = sel;
            }
            match select(EVENTS.receive(), Timer::at(at + Duration::from_secs(10))).await {
                Either::First(Event::Knob { dir, .. }) => {
                    hw::HAPTIC.signal(hw::Buzz::Tick);
                    sel = (sel as i32 + dir as i32).clamp(0, list.len() as i32 - 1) as usize;
                    at = Instant::now();
                }
                Either::First(Event::Tap { x, y }) => {
                    hw::HAPTIC.signal(hw::Buzz::Click);
                    if let Some(i) = (0..list.len()).find(|&i| {
                        let (cx, cy, _) = m::chooser_at(list.len(), i);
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
