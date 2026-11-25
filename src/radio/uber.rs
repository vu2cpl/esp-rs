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
//! The page owns the receiver; the dial shows what the page's STATE says.
//! While the page is connected the dial controls UberSDR, and the Flex link
//! keeps running underneath: a tap on the link line switches between them,
//! and the dial goes back to the Flex when the page goes quiet.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_futures::select::{Either3, select3};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::Read;
use esp_hal::{Async, usb::usb_serial_jtag::UsbSerialJtagRx};
use heapless::Vec;

use super::{BANDS, Link, Mode, UBER_UP, USE_UBER, WANT_UBER, update_uber};

/// The next HELLO is a new connection (power-up, or after the page said BYE):
/// someone pressed Connect, so the dial switches to UberSDR. A HELLO after a
/// mere gap (a background tab, a busy page) keeps the operator's choice.
static FRESH: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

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
const HELLO: u8 = 1;
const INPUT: u8 = 2;
const STATE: u8 = 3;
const NAME_T: u8 = 4;
const BYE: u8 = 6;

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

/// Send one frame. esp-println's lock keeps log lines from landing inside it.
fn send(t: u8, payload: &[u8]) {
    let mut f: Vec<u8, 80> = Vec::new();
    if encode_frame(t, payload, &mut f).is_some() {
        esp_println::Printer::write_bytes(&f);
    }
}

fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The page's tuning step, as last reported.
static PAGE_STEP: AtomicU32 = AtomicU32::new(0);

fn on_frame(t: u8, p: &[u8], up: &mut bool, last: &mut Instant) {
    *last = Instant::now();
    match t {
        HELLO => {
            let mut a: Vec<u8, 40> = Vec::new();
            let _ = a.push(1);
            let _ = a.extend_from_slice(NAME.as_bytes());
            send(HELLO, &a);
            if !*up {
                *up = true;
                log::info!("uber: page connected over USB");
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
            }
        }
        STATE if p.len() >= 20 && p[0] == 1 => {
            let hz = u32le(p, 1);
            let mode = PAGE_MODES.get(p[5] as usize).copied().flatten();
            let vol = p[8].min(100);
            PAGE_STEP.store(u32le(p, 14), Ordering::Relaxed);
            update_uber(|s| {
                s.link = Link::Up;
                if hz != 0 {
                    s.set_freq(hz);
                }
                s.mode = mode;
                s.volume = vol;
            });
        }
        NAME_T => {
            let name = core::str::from_utf8(p).unwrap_or("UberSDR");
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
    loop {
        match select3(rx.read(&mut chunk), CMDS.receive(), Timer::after(Duration::from_millis(500))).await {
            Either3::First(Ok(n)) => {
                for &b in &chunk[..n] {
                    if b != 0 {
                        if acc.push(b).is_err() {
                            over = true;
                        }
                        continue;
                    }
                    if !over && acc.len() >= 3 && cobs_decode(&acc, &mut dec).is_some() && dec.len() >= 3 {
                        let k = dec.len();
                        if crc16(&dec[..k - 2]) == u16::from_le_bytes([dec[k - 2], dec[k - 1]]) {
                            let (t, p) = (dec[0], &dec[1..k - 2]);
                            // Copy out: `on_frame` may send, which doesn't touch `dec`.
                            let mut pl: Vec<u8, 256> = Vec::new();
                            let _ = pl.extend_from_slice(p);
                            on_frame(t, &pl, &mut up, &mut last);
                        }
                    }
                    acc.clear();
                    over = false;
                }
            }
            Either3::First(Err(_)) => {}
            Either3::Second(cmd) => {
                if up && USE_UBER.load(Ordering::Relaxed) {
                    act(cmd);
                }
            }
            Either3::Third(_) => {}
        }
        if up && last.elapsed() > SILENT {
            up = false;
            log::info!("uber: page gone");
            UBER_UP.store(false, Ordering::Relaxed);
            USE_UBER.store(false, Ordering::Relaxed);
            update_uber(|s| s.link = Link::Connecting);
            super::CHANGED.signal(());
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
