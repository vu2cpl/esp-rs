//! UberSDR over USB: the dial as a remote for the UberSDR v2 web page
//! (SDR Control -> Dial, link "USB"), in Chrome or Edge on the computer the
//! dial is plugged into.
//!
//! The protocol is madpsy's (ubersdr_dial `docs/PROTOCOL.md`; the page's side
//! is `static/v2/src/controls/dial.js` in ka9q_ubersdr). Records travel over
//! the ESP32-S3's own USB-Serial/JTAG port, which also carries the log text,
//! so each one is framed: `0x00 COBS([type][payload][crc16 LE]) 0x00`, CRC-16/
//! CCITT-FALSE over type and payload. The page drops anything between zeros
//! that isn't a good frame (that was log text).
//!
//! - page -> dial: HELLO (once a second), STATE (28 bytes), NAME, SPEC
//!   (waterfall lines; ignored here), BYE.
//! - dial -> page: HELLO + our name (the answer to each HELLO), INPUT
//!   (`[code][value i8]` pairs: 1 = tune detents, 2 = volume detents,
//!   32 + i mode, 48 + i band, 64 + i tuning step).
//!
//! Over Bluetooth ([`super::ble`]) the same records arrive as GATT writes;
//! that task hands them in here as frames ([`BLE_IN`]) and sends our input
//! records as notifications ([`BLE_OUT`]).
//!
//! The page owns the receiver; the dial shows what the page's STATE says.
//! While the page is connected the dial controls UberSDR, and the Flex link
//! keeps running underneath: a tap on the link line switches between them,
//! and the dial goes back to the Flex when the page goes quiet.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use core::cell::RefCell;

use dial_view::uber_view::UberState;
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::Read;
use esp_hal::{Async, usb::usb_serial_jtag::UsbSerialJtagRx};
use heapless::{String, Vec};

use super::{BANDS, Link, Mode, STAY_UBER, UBER_UP, USE_UBER, WANT_UBER, update_uber};

/// The next HELLO is a new connection (power-up, or after the page said BYE):
/// someone pressed Connect, so the dial switches to UberSDR. A HELLO after a
/// mere gap (a background tab, a busy page) keeps the operator's choice.
static FRESH: AtomicBool = AtomicBool::new(true);

/// Waterfall lines a second asked of the page (menu: Background speed).
pub static WF_RATE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(5);

/// The rate to ask for now: Smooth (10/s) only over USB. Over Bluetooth,
/// next to the Wi-Fi audio, 10 lines/s made the page's writes fail; it fell
/// back to 8-byte pieces and then lost the link (2026-11-25). madpsy's dial
/// has Wi-Fi off in Bluetooth mode, so it can afford 10.
pub fn wf_rate() -> u8 {
    let r = WF_RATE.load(Ordering::Relaxed);
    if VIA_BLE.load(Ordering::Relaxed) { r.min(5) } else { r }
}

/// What the UI asks UberSDR to do. Tuning is relative: the page applies its
/// own step, snapped to its own grid.
#[derive(Clone, Copy, Debug)]
pub enum UberCmd {
    /// `count` detents of `step_hz`, `dir` = +1 / -1.
    Tune { step_hz: u32, dir: i8, count: u8 },
    /// One volume detent (the page moves 5 %).
    Volume(i8),
    /// Index into [`BANDS`].
    Band(usize),
    Mode(Mode),
}

pub static CMDS: Channel<CriticalSectionRawMutex, UberCmd, 16> = Channel::new();

/// The name the page shows for us.
const NAME: &str = "VU2CPL Knob Dial";

/// The page says HELLO every second; after this long without a frame it is gone.
const SILENT: Duration = Duration::from_secs(3);

// Frame types.
pub const HELLO: u8 = 1;
const INPUT: u8 = 2;
pub const STATE: u8 = 3;
pub const NAME_T: u8 = 4;
pub const SPEC: u8 = 5;
pub const BYE: u8 = 6;

/// The page is connected over Bluetooth (set by [`super::ble`]).
pub static VIA_BLE: AtomicBool = AtomicBool::new(false);
/// Page -> dial records from Bluetooth, as `(frame type, payload)`.
pub static BLE_IN: Channel<CriticalSectionRawMutex, (u8, Vec<u8, 176>), 6> = Channel::new();
/// Dial -> page input records for Bluetooth notifications.
pub static BLE_OUT: Channel<CriticalSectionRawMutex, Vec<u8, 40>, 4> = Channel::new();

/// The page's mode table (v2 `MODES`, in order).
const PAGE_MODES: [Option<Mode>; 9] = [
    Some(Mode::Lsb), // lsb
    Some(Mode::Usb), // usb
    Some(Mode::Am),  // am
    Some(Mode::Sam), // sam
    Some(Mode::Fm),  // nfm
    Some(Mode::Fm),  // fm
    Some(Mode::Cw),  // cwl
    Some(Mode::Cw),  // cwu
    None,            // iq
];

/// The modes the dial offers on UberSDR, in the MODE page's order.
pub const MODES: [Mode; 6] = [Mode::Lsb, Mode::Usb, Mode::Cw, Mode::Am, Mode::Sam, Mode::Fm];

fn page_mode_index(m: Mode) -> Option<u8> {
    Some(match m {
        Mode::Lsb | Mode::DigL => 0,
        Mode::Usb | Mode::DigU => 1,
        Mode::Am => 2,
        Mode::Sam => 3,
        Mode::Fm => 4, // nfm
        Mode::Cw => 7, // cwu
    })
}

/// The page's band picker (`DIAL_BANDS`), which has 60 m.
const PAGE_BANDS: [&str; 11] = ["160m", "80m", "60m", "40m", "30m", "20m", "17m", "15m", "12m", "10m", "6m"];

/// The page's tuning steps (v2 `TUNING_STEPS`).
const PAGE_STEPS: [u32; 9] = [1, 10, 100, 500, 1000, 5000, 9000, 10000, 100000];

pub fn crc16(data: &[u8]) -> u16 {
    let mut c: u16 = 0xffff;
    for &b in data {
        c ^= (b as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 };
        }
    }
    c
}

/// COBS-decode `src` (no zero bytes in it) into `out`. None if malformed.
pub fn cobs_decode<const N: usize>(src: &[u8], out: &mut Vec<u8, N>) -> Option<()> {
    out.clear();
    let mut i = 0;
    while i < src.len() {
        let code = src[i] as usize;
        if code == 0 || i + code > src.len() {
            return None;
        }
        out.extend_from_slice(&src[i + 1..i + code]).ok()?;
        i += code;
        if code < 0xff && i < src.len() {
            out.push(0).ok()?;
        }
    }
    Some(())
}

/// `0x00 COBS(type, payload, crc) 0x00` into `out`.
pub fn encode_frame<const N: usize>(t: u8, payload: &[u8], out: &mut Vec<u8, N>) -> Option<()> {
    let mut raw: Vec<u8, 64> = Vec::new();
    raw.push(t).ok()?;
    raw.extend_from_slice(payload).ok()?;
    let c = crc16(&raw);
    raw.extend_from_slice(&c.to_le_bytes()).ok()?;
    out.clear();
    out.push(0).ok()?;
    let mut code_at = out.len();
    out.push(0).ok()?;
    let mut code: u8 = 1;
    for &b in raw.iter() {
        if b == 0 {
            out[code_at] = code;
            code_at = out.len();
            out.push(0).ok()?;
            code = 1;
        } else {
            out.push(b).ok()?;
            code += 1;
            if code == 0xff {
                out[code_at] = code;
                code_at = out.len();
                out.push(0).ok()?;
                code = 1;
            }
        }
    }
    out[code_at] = code;
    out.push(0).ok()?;
    Some(())
}

/// Send one frame. The port's turn-taking (shared.rs) keeps log lines from
/// landing inside it.
/// With the page on Bluetooth, input records go out as notifications and
/// nothing goes to USB.
fn send(t: u8, payload: &[u8]) {
    if VIA_BLE.load(Ordering::Relaxed) {
        if t == INPUT {
            let mut v: Vec<u8, 40> = Vec::new();
            let _ = v.extend_from_slice(&payload[..payload.len().min(40)]);
            let _ = BLE_OUT.try_send(v);
        }
        return;
    }
    let mut f: Vec<u8, 80> = Vec::new();
    if encode_frame(t, payload, &mut f).is_some() {
        crate::shared::usb_write(&f);
    }
}

fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The page's tuning step, as last reported.
static PAGE_STEP: AtomicU32 = AtomicU32::new(0);

/// What the page reports, for the UberSDR screen.
pub static US: Mutex<CriticalSectionRawMutex, RefCell<UberState>> = Mutex::new(RefCell::new(UberState {
    connected: false,
    valid: false,
    usb: true,
    wifi: false,
    name: String::new(),
    freq: 0,
    mode: 255,
    snr: None,
    dbfs: None,
    audio_up: false,
    sql_on: false,
    sql_open: false,
    muted: false,
    locked: false,
    volume: 0,
    sql_db: None,
    bw_lo: 0,
    bw_hi: 0,
    step: 0,
    min_hz: 10_000,
    max_hz: 30_000_000,
}));

pub fn state() -> UberState {
    US.lock(|s| s.borrow().clone())
}

pub(crate) fn set(f: impl FnOnce(&mut UberState)) {
    US.lock(|s| f(&mut s.borrow_mut()));
    super::CHANGED.signal(());
}

/// One whole spectrum line (160 points, dB = byte / 2 - 160).
#[derive(Clone)]
pub struct Line {
    pub pts: [u8; 160],
    pub center: u32,
    pub span: u32,
}

/// Lines for the UI (it keeps the waterfall); old ones drop when it is busy.
pub static LINES: Channel<CriticalSectionRawMutex, Line, 3> = Channel::new();

/// Input records for the page (`[code][value]`), from the UberSDR screen.
pub static RAW: Channel<CriticalSectionRawMutex, (u8, i8), 32> = Channel::new();

/// Queue one input record (dropped while the page isn't connected).
pub fn input(code: u8, value: i8) {
    if super::receiver::LOCAL.load(Ordering::Relaxed) {
        let _ = super::receiver::IN.try_send((code, value));
    } else if UBER_UP.load(Ordering::Relaxed) {
        let _ = RAW.try_send((code, value));
    }
}

fn i16le(b: &[u8], at: usize) -> i32 {
    i16::from_le_bytes([b[at], b[at + 1]]) as i32
}

fn on_frame(t: u8, p: &[u8], up: &mut bool, last: &mut Instant, line: &mut Line) {
    *last = Instant::now();
    match t {
        HELLO => {
            let mut a: Vec<u8, 40> = Vec::new();
            let _ = a.push(1);
            let _ = a.extend_from_slice(NAME.as_bytes());
            send(HELLO, &a);
            if !*up {
                *up = true;
                let ble = VIA_BLE.load(Ordering::Relaxed);
                log::info!("uber: page connected over {}", if ble { "Bluetooth" } else { "USB" });
                UBER_UP.store(true, Ordering::Relaxed);
                if FRESH.swap(false, Ordering::Relaxed) {
                    WANT_UBER.store(true, Ordering::Relaxed);
                }
                USE_UBER.store(WANT_UBER.load(Ordering::Relaxed), Ordering::Relaxed);
                update_uber(|s| {
                    s.link = Link::Up;
                    if s.label.is_empty() {
                        let _ = s.label.push_str("UberSDR");
                    }
                });
                set(|s| {
                    s.connected = true;
                    s.usb = !ble;
                    s.wifi = false;
                });
                // Waterfall lines a second (his Battery 5 / Smooth 10). Over
                // Bluetooth the page skips lines while the link is busy.
                send(INPUT, &[96, wf_rate()]);
            }
        }
        STATE if p.len() >= 20 && p[0] == 1 => {
            let hz = u32le(p, 1);
            let mode = PAGE_MODES.get(p[5] as usize).copied().flatten();
            let vol = p[8].min(100);
            PAGE_STEP.store(u32le(p, 14), Ordering::Relaxed);
            let fl = p[7];
            let (lo, hi) = if p.len() >= 28 { (u32le(p, 20), u32le(p, 24)) } else { (0, 0) };
            set(|s| {
                s.valid = true;
                s.freq = hz;
                s.mode = p[5];
                s.snr = (p[6] as i8 != -128).then_some(p[6] as i8 as f32);
                s.dbfs = (fl & 32 != 0).then(|| i16le(p, 18) as f32 / 100.0);
                s.audio_up = fl & 1 != 0;
                s.sql_on = fl & 2 != 0;
                s.sql_open = fl & 4 != 0;
                s.muted = fl & 8 != 0;
                s.locked = fl & 16 != 0;
                s.volume = p[8].min(100);
                s.sql_db = (p[9] as i8 != -128).then_some(p[9] as i8 as f32);
                s.bw_lo = i16le(p, 10);
                s.bw_hi = i16le(p, 12);
                s.step = u32le(p, 14);
                (s.min_hz, s.max_hz) = if hi > lo { (lo, hi) } else { (10_000, 30_000_000) };
            });
            update_uber(|s| {
                s.link = Link::Up;
                if hz != 0 {
                    s.set_freq(hz);
                }
                s.mode = mode;
                s.volume = vol;
            });
        }
        SPEC if p.len() >= 12 && p[0] == 1 => {
            let (first, count) = (p[2] as usize, p[3] as usize);
            let (center, span) = (u32le(p, 4), u32le(p, 8));
            if first == 0 {
                line.center = center;
                line.span = span;
            }
            let pts = &p[12..];
            for i in 0..count.min(pts.len()) {
                if let Some(d) = line.pts.get_mut(first + i) {
                    *d = pts[i];
                }
            }
            if first + count >= 160 {
                let _ = LINES.try_send(line.clone());
                super::CHANGED.signal(());
            }
        }
        NAME_T => {
            let name = core::str::from_utf8(p).unwrap_or("UberSDR");
            set(|s| {
                s.name.clear();
                for c in name.chars() {
                    if s.name.push(c).is_err() {
                        break;
                    }
                }
            });
            update_uber(|s| {
                s.label.clear();
                for c in name.chars() {
                    if s.label.push(if c.is_ascii() { c } else { '-' }).is_err() {
                        break;
                    }
                }
            });
        }
        BYE => {
            *last = Instant::from_ticks(0);
            FRESH.store(true, Ordering::Relaxed);
        }
        _ => {}
    }
}

fn act(cmd: UberCmd) {
    let mut out: Vec<u8, 8> = Vec::new();
    match cmd {
        UberCmd::Tune { step_hz, dir, count } => {
            let cur = PAGE_STEP.load(Ordering::Relaxed);
            if cur != step_hz
                && let Some(i) = PAGE_STEPS.iter().position(|s| *s == step_hz)
            {
                let _ = out.extend_from_slice(&[64 + i as u8, 0]);
                PAGE_STEP.store(step_hz, Ordering::Relaxed);
            }
            let _ = out.extend_from_slice(&[1, (dir as i32 * count.min(100) as i32) as i8 as u8]);
        }
        UberCmd::Volume(d) => {
            let _ = out.extend_from_slice(&[2, d as u8]);
        }
        UberCmd::Band(b) => {
            if let Some(i) = BANDS.get(b).and_then(|b| PAGE_BANDS.iter().position(|n| *n == b.name)) {
                let _ = out.extend_from_slice(&[48 + i as u8, 0]);
            }
        }
        UberCmd::Mode(m) => {
            if let Some(i) = page_mode_index(m) {
                let _ = out.extend_from_slice(&[32 + i, 0]);
            }
        }
    }
    if !out.is_empty() {
        send(INPUT, &out);
    }
}

pub async fn run(mut rx: UsbSerialJtagRx<'static, Async>) -> ! {
    let mut chunk = [0u8; 64];
    // One frame between zeros. A SPEC line is ~200 bytes; longer runs are
    // log text echoed back or noise, and are dropped.
    let mut acc: Vec<u8, 256> = Vec::new();
    let mut over = false;
    let mut dec: Vec<u8, 256> = Vec::new();
    let mut up = false;
    let mut last = Instant::from_ticks(0);
    let mut line = Line { pts: [0; 160], center: 0, span: 0 };
    // Link counters, logged every 5 s while a page is up: bytes, good
    // frames, bad frames (COBS / CRC), over-long runs, read errors.
    let mut ct = [0u32; 5];
    let mut ct_at = Instant::now();
    loop {
        let ble_or_tick = select(BLE_IN.receive(), Timer::after(Duration::from_millis(500)));
        match select4(rx.read(&mut chunk), CMDS.receive(), RAW.receive(), ble_or_tick).await {
            Either4::First(Ok(n)) => {
                ct[0] += n as u32;
                for &b in &chunk[..n] {
                    if b != 0 {
                        if acc.push(b).is_err() {
                            over = true;
                        }
                        continue;
                    }
                    if over {
                        ct[3] += 1;
                    } else if !acc.is_empty() {
                        let ok = acc.len() >= 3 && cobs_decode(&acc, &mut dec).is_some() && dec.len() >= 3 && {
                            let k = dec.len();
                            crc16(&dec[..k - 2]) == u16::from_le_bytes([dec[k - 2], dec[k - 1]])
                        };
                        if ok {
                            ct[1] += 1;
                            let k = dec.len();
                            // Copy out: `on_frame` may send, which doesn't touch `dec`.
                            let mut pl: Vec<u8, 256> = Vec::new();
                            let _ = pl.extend_from_slice(&dec[1..k - 2]);
                            if !super::receiver::LOCAL.load(Ordering::Relaxed) {
                                on_frame(dec[0], &pl, &mut up, &mut last, &mut line);
                            }
                        } else {
                            ct[2] += 1;
                        }
                    }
                    acc.clear();
                    over = false;
                }
            }
            Either4::First(Err(_)) => ct[4] += 1,
            Either4::Second(cmd) => {
                if up && USE_UBER.load(Ordering::Relaxed) {
                    act(cmd);
                }
            }
            Either4::Third(first) => {
                // Batch what is queued; merge runs of the same code (knob
                // detents, pan) while the sum fits in an i8.
                let mut out: Vec<u8, 40> = Vec::new();
                let push = |(c, v): (u8, i8), out: &mut Vec<u8, 40>| {
                    let n = out.len();
                    if n >= 2 && out[n - 2] == c && (1..=6).contains(&c) {
                        let sum = out[n - 1] as i8 as i32 + v as i32;
                        if (-127..=127).contains(&sum) {
                            out[n - 1] = sum as i8 as u8;
                            return;
                        }
                    }
                    let _ = out.extend_from_slice(&[c, v as u8]);
                };
                push(first, &mut out);
                while let Ok(r) = RAW.try_receive() {
                    push(r, &mut out);
                }
                if up {
                    send(INPUT, &out);
                }
            }
            Either4::Fourth(Either::First((t, p))) => {
                if !super::receiver::LOCAL.load(Ordering::Relaxed) {
                    on_frame(t, &p, &mut up, &mut last, &mut line)
                }
            }
            Either4::Fourth(Either::Second(())) => {}
        }
        // Bluetooth has no HELLO beat: the connection is the link.
        if up && VIA_BLE.load(Ordering::Relaxed) {
            last = Instant::now();
        }
        if ct_at.elapsed() > Duration::from_secs(5) {
            if up || ct[0] > 0 {
                log::info!("uber: rx {} B, {} frames, {} bad, {} long, {} errors", ct[0], ct[1], ct[2], ct[3], ct[4]);
            }
            ct = [0; 5];
            ct_at = Instant::now();
        }
        if up && last.elapsed() > SILENT {
            up = false;
            log::info!("uber: page gone");
            UBER_UP.store(false, Ordering::Relaxed);
            USE_UBER.store(STAY_UBER.load(Ordering::Relaxed), Ordering::Relaxed);
            // In Receiver mode the screen's state is the receiver's.
            if !super::receiver::LOCAL.load(Ordering::Relaxed) {
                update_uber(|s| s.link = Link::Connecting);
                set(|s| {
                    s.connected = false;
                    s.valid = false;
                    s.name.clear();
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_check_value() {
        // CRC-16/CCITT-FALSE of "123456789".
        assert_eq!(crc16(b"123456789"), 0x29b1);
    }

    #[test]
    fn frame_round_trip() {
        let mut f: Vec<u8, 80> = Vec::new();
        encode_frame(3, &[1, 0, 0, 7, 0, 0xff], &mut f).unwrap();
        assert_eq!(f[0], 0);
        assert_eq!(*f.last().unwrap(), 0);
        assert!(!f[1..f.len() - 1].contains(&0));
        let mut d: Vec<u8, 80> = Vec::new();
        cobs_decode(&f[1..f.len() - 1], &mut d).unwrap();
        assert_eq!(&d[..7], &[3, 1, 0, 0, 7, 0, 0xff]);
    }
}
