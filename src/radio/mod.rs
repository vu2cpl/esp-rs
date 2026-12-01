//! What the dial knows about the radio, and what it asks the radio to do.
//!
//! Two interchangeable links fill [`STATE`] and act on [`CMDS`]:
//! - [`flex`]: the Flex 6000 SmartSDR API, TCP 4992, straight to the radio;
//! - [`tci`]: AetherSDR's TCI WebSocket (default port 50001).
//!
//! The UI never talks to a link directly. It reads [`snapshot`], sends
//! with [`send`], and redraws when [`CHANGED`] fires.
//!
//! [`uber`] (UberSDR's web page over USB) runs beside them with its own
//! state, [`UBER`]; while [`USE_UBER`] is set the UI shows and drives it.

pub mod flex;
pub mod flexaudio;
pub mod tci;
pub mod uber;
pub mod ble;
pub mod receiver;
pub mod instances;
pub mod rig;

use core::sync::atomic::{AtomicBool, Ordering};

use core::cell::RefCell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, Instant};
use heapless::String;

/// Which link is up, for the status line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Link {
    NoWifi,
    Connecting,
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Lsb,
    Usb,
    Cw,
    DigU,
    DigL,
    Am,
    Sam,
    Fm,
}

impl Mode {
    pub const ALL: [Mode; 8] =
        [Mode::Lsb, Mode::Usb, Mode::Cw, Mode::DigU, Mode::DigL, Mode::Am, Mode::Sam, Mode::Fm];

    /// The name the screen shows, and the name the Flex API uses.
    pub fn flex_name(self) -> &'static str {
        match self {
            Mode::Lsb => "LSB",
            Mode::Usb => "USB",
            Mode::Cw => "CW",
            Mode::DigU => "DIGU",
            Mode::DigL => "DIGL",
            Mode::Am => "AM",
            Mode::Sam => "SAM",
            Mode::Fm => "FM",
        }
    }

    /// TCI modulation name (lower case on the wire).
    pub fn tci_name(self) -> &'static str {
        match self {
            Mode::Lsb => "lsb",
            Mode::Usb => "usb",
            Mode::Cw => "cw",
            Mode::DigU => "digu",
            Mode::DigL => "digl",
            Mode::Am => "am",
            Mode::Sam => "sam",
            Mode::Fm => "nfm",
        }
    }

    /// Parse either protocol's name, case-insensitive.
    pub fn parse(s: &str) -> Option<Mode> {
        let mut up: String<8> = String::new();
        for c in s.chars().take(8) {
            let _ = up.push(c.to_ascii_uppercase());
        }
        Some(match up.as_str() {
            "LSB" => Mode::Lsb,
            "USB" => Mode::Usb,
            "CW" | "CWL" | "CWU" => Mode::Cw,
            "DIGU" => Mode::DigU,
            "DIGL" => Mode::DigL,
            "AM" => Mode::Am,
            "SAM" => Mode::Sam,
            "FM" | "NFM" | "DFM" => Mode::Fm,
            _ => return None,
        })
    }
}

/// An amateur band: its name, edges, and where to land when jumping to it.
pub struct Band {
    pub name: &'static str,
    pub lo_hz: u32,
    pub hi_hz: u32,
    pub home_hz: u32,
    pub home_mode: Mode,
}

/// IARU Region 3 edges (VU). 60 m is left out: not allocated in India.
pub const BANDS: &[Band] = &[
    Band { name: "160m", lo_hz: 1_810_000, hi_hz: 2_000_000, home_hz: 1_840_000, home_mode: Mode::Lsb },
    Band { name: "80m", lo_hz: 3_500_000, hi_hz: 3_900_000, home_hz: 3_573_000, home_mode: Mode::DigU },
    Band { name: "40m", lo_hz: 7_000_000, hi_hz: 7_300_000, home_hz: 7_074_000, home_mode: Mode::DigU },
    Band { name: "30m", lo_hz: 10_100_000, hi_hz: 10_150_000, home_hz: 10_136_000, home_mode: Mode::DigU },
    Band { name: "20m", lo_hz: 14_000_000, hi_hz: 14_350_000, home_hz: 14_074_000, home_mode: Mode::DigU },
    Band { name: "17m", lo_hz: 18_068_000, hi_hz: 18_168_000, home_hz: 18_100_000, home_mode: Mode::DigU },
    Band { name: "15m", lo_hz: 21_000_000, hi_hz: 21_450_000, home_hz: 21_074_000, home_mode: Mode::DigU },
    Band { name: "12m", lo_hz: 24_890_000, hi_hz: 24_990_000, home_hz: 24_915_000, home_mode: Mode::DigU },
    Band { name: "10m", lo_hz: 28_000_000, hi_hz: 29_700_000, home_hz: 28_074_000, home_mode: Mode::DigU },
    Band { name: "6m", lo_hz: 50_000_000, hi_hz: 54_000_000, home_hz: 50_313_000, home_mode: Mode::DigU },
];

pub fn band_of(hz: u32) -> Option<usize> {
    BANDS.iter().position(|b| hz >= b.lo_hz && hz <= b.hi_hz)
}

#[derive(Clone, Debug)]
pub struct RadioState {
    pub link: Link,
    /// "6600 slice A" / "AetherSDR" — whatever the link can say about itself.
    pub label: String<24>,
    pub freq_hz: u32,
    pub mode: Option<Mode>,
    /// 0..=100.
    pub volume: u8,
    /// Last frequency used on each band, so band jumps return there.
    pub band_memory: [u32; BANDS.len()],
    /// The last frequency the dial sent, and when. Until the radio reports
    /// that frequency back, its other reports are echoes of older steps and
    /// are ignored (applying them made the band and frequency jump back and
    /// forth while tuning).
    pub pending: Option<(u32, Instant)>,
}

impl RadioState {
    pub const fn new() -> Self {
        let mut mem = [0u32; BANDS.len()];
        let mut i = 0;
        while i < BANDS.len() {
            mem[i] = BANDS[i].home_hz;
            i += 1;
        }
        Self {
            link: Link::NoWifi,
            label: String::new(),
            freq_hz: 0,
            mode: None,
            volume: 50,
            band_memory: mem,
            pending: None,
        }
    }

    /// Apply a frequency report from the radio, unless it is an echo of an
    /// older step the dial sent. If the radio never confirms (it clamped or
    /// rejected the step), its own word wins after 2 s.
    pub fn radio_freq(&mut self, hz: u32) {
        if let Some((want, at)) = self.pending {
            if hz == want {
                self.pending = None;
            } else if at.elapsed() < Duration::from_secs(2) {
                return;
            } else {
                self.pending = None;
            }
        }
        self.set_freq(hz);
    }

    /// The dial tuned the radio itself: show it now and expect the echo.
    pub fn local_freq(&mut self, hz: u32) {
        self.set_freq(hz);
        self.pending = Some((hz, Instant::now()));
    }

    pub fn set_freq(&mut self, hz: u32) {
        self.freq_hz = hz;
        if let Some(b) = band_of(hz) {
            self.band_memory[b] = hz;
        }
    }
}

impl Default for RadioState {
    fn default() -> Self {
        Self::new()
    }
}

/// What the UI asks the active link to do. Frequencies are absolute: the UI
/// owns the arithmetic so both links behave the same.
#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    Tune(u32),
    Mode(Mode),
    Volume(u8),
    /// Push-to-talk changed (the state is `flex::PTT`): wake the link.
    Ptt,
    /// A Flex setting from the cog menu's Radio list.
    Rig(rig::Set),
}

pub static STATE: Mutex<CriticalSectionRawMutex, RefCell<RadioState>> =
    Mutex::new(RefCell::new(RadioState::new()));
pub static CMDS: Channel<CriticalSectionRawMutex, Cmd, 16> = Channel::new();
pub static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// UberSDR's receiver, as its page reports it.
pub static UBER: Mutex<CriticalSectionRawMutex, RefCell<RadioState>> =
    Mutex::new(RefCell::new(RadioState::new()));
/// The UberSDR page is connected.
pub static UBER_UP: AtomicBool = AtomicBool::new(false);
/// The dial shows and controls UberSDR (else the Flex / TCI link).
pub static USE_UBER: AtomicBool = AtomicBool::new(false);
/// The operator's choice while the page is connected (a tap on the link
/// line); kept across short gaps in the page's link.
pub static WANT_UBER: AtomicBool = AtomicBool::new(true);
/// UberSDR was chosen at start-up (or in its menu): its screen stays up,
/// waiting, while no page is connected, instead of falling back to the radio.
pub static STAY_UBER: AtomicBool = AtomicBool::new(false);

pub fn uber_active() -> bool {
    USE_UBER.load(Ordering::Relaxed)
}

/// Disconnected by hand (the menu's Disconnect) or for deep sleep: the
/// UberSDR session closes (Receiver mode's audio and spectrum) and the Flex
/// link leaves the radio (Flex TRX's slice and streams go with it), so the
/// server and the radio free the slot at once. Any knob turn or touch
/// clears it and the dial connects again.
static RELEASED: AtomicBool = AtomicBool::new(false);

pub fn released() -> bool {
    RELEASED.load(Ordering::Relaxed)
}

pub fn release(on: bool) {
    if RELEASED.swap(on, Ordering::Relaxed) != on {
        log::info!("radio: {}", if on { "disconnected (released)" } else { "connecting again" });
        CHANGED.signal(());
    }
}

/// Switch between UberSDR and the radio link (only while the page is up).
pub fn toggle_uber() {
    if !UBER_UP.load(Ordering::Relaxed) || receiver_on() {
        return;
    }
    let on = !uber_active();
    WANT_UBER.store(on, Ordering::Relaxed);
    USE_UBER.store(on, Ordering::Relaxed);
    CHANGED.signal(());
}

/// Which UberSDR the dial uses when it shows UberSDR: 1 the controller
/// (the web page drives it), 2 the receiver (the dial on Wi-Fi itself).
pub static LAST_UBER: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(1);

/// Start in a start-up choice: 0 Flex Controller (the knob for AetherSDR's
/// slice), 1 UberSDR Controller, 2 UberSDR Receiver, 3 Flex TRX (the dial
/// is a Flex client of its own), 4 OWRX Receiver (Receiver mode on an
/// OpenWebRX receiver, with its own server and tuning).
pub fn start(mode: u8) {
    release(false);
    let uber = matches!(mode, 1 | 2 | 4);
    if uber {
        LAST_UBER.store(if mode == 4 { 2 } else { mode }, Ordering::Relaxed);
    }
    receiver::OWRX.store(mode == 4, Ordering::Relaxed);
    flex::TRX.store(mode == 3, Ordering::Relaxed);
    set_uber(uber);
    ble::coex_update();
}

/// The mode the dial is in now (as [`start`] takes it).
pub fn mode_now() -> u8 {
    match (uber_active(), receiver_on(), flex::TRX.load(Ordering::Relaxed)) {
        (true, false, _) => 1,
        (true, true, _) => if receiver::OWRX.load(Ordering::Relaxed) { 4 } else { 2 },
        (false, _, true) => 3,
        (false, _, false) => 0,
    }
}

/// Receiver mode is on.
pub fn receiver_on() -> bool {
    receiver::LOCAL.load(Ordering::Relaxed)
}

/// Show UberSDR (and keep its screen without a page), or go to the radio.
pub fn set_uber(on: bool) {
    let local = on && LAST_UBER.load(Ordering::Relaxed) == 2;
    receiver::LOCAL.store(local, Ordering::Relaxed);
    STAY_UBER.store(on, Ordering::Relaxed);
    WANT_UBER.store(on, Ordering::Relaxed);
    USE_UBER.store(on, Ordering::Relaxed);
    CHANGED.signal(());
}

pub fn with_state<R>(f: impl FnOnce(&mut RadioState) -> R) -> R {
    STATE.lock(|s| f(&mut s.borrow_mut()))
}

/// Change the radio link's state and wake the UI (the links call this).
pub fn update(f: impl FnOnce(&mut RadioState)) {
    with_state(f);
    CHANGED.signal(());
}

pub fn update_uber(f: impl FnOnce(&mut RadioState)) {
    UBER.lock(|s| f(&mut s.borrow_mut()));
    CHANGED.signal(());
}

/// Change whichever state the UI shows (its own guesses, e.g. a new volume).
pub fn update_active(f: impl FnOnce(&mut RadioState)) {
    if uber_active() { update_uber(f) } else { update(f) }
}

/// What the UI shows: UberSDR's state while it is active, else the radio's.
pub fn snapshot() -> RadioState {
    if uber_active() { UBER.lock(|s| s.borrow().clone()) } else { with_state(|s| s.clone()) }
}

/// The modes the MODE page offers on the active link.
pub fn modes() -> &'static [Mode] {
    if uber_active() { &uber::MODES } else { &Mode::ALL }
}

/// Space-separated `key=value` lookup that matches the whole key.
///
/// A plain substring search is wrong: a Flex slice status carries `mode=`
/// and also `agc_mode=`, `rfgain_mode=`... (lesson from esp32-vukeyer).
pub fn kv<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.split(' ').find_map(|tok| {
        let (k, v) = tok.split_once('=')?;
        (k == key).then_some(v)
    })
}

/// Parse "14.074000" (MHz, as Flex reports it) into Hz without floats.
pub fn mhz_str_to_hz(s: &str) -> Option<u32> {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let mut hz: u64 = int.parse::<u64>().ok()? * 1_000_000;
    let mut scale = 100_000u64;
    for c in frac.chars().take(6) {
        hz += c.to_digit(10)? as u64 * scale;
        scale /= 10;
    }
    u32::try_from(hz).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mhz() {
        assert_eq!(mhz_str_to_hz("14.074000"), Some(14_074_000));
        assert_eq!(mhz_str_to_hz("7.1"), Some(7_100_000));
    }

    #[test]
    fn kv_exact() {
        let b = "slice 0 agc_mode=med mode=USB RF_frequency=14.074000";
        assert_eq!(kv(b, "mode"), Some("USB"));
    }
}
