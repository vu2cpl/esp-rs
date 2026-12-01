//! UberSDR Receiver mode: the dial is its own UberSDR client over Wi-Fi, no
//! web page in the loop (madpsy's Receiver mode, ubersdr_dial
//! `src/app/sdr.cpp` + `local_radio.cpp`).
//!
//! - The UberSDR screen's input records (the codes it sends a page:
//!   [`super::uber::input`]) come here while [`LOCAL`] is set. This module
//!   keeps the receiver's frequency, mode, filter, zoom, step, volume and
//!   squelch, and publishes them as the screen's [`UberState`], so the
//!   screen and the audio session ([`crate::audio`]) follow as they follow
//!   the page.
//! - Spectrum: `POST /connection`, then the WebSocket
//!   `/ws/user-spectrum?user_session_id=..&mode=binary8&version=2`. Frames:
//!   `SPEC`, version 2, flags 0x05 (full: ref i16 centi-dB, step u8 centi-dB,
//!   one code per bin) or 0x06 (delta: a change mask, LSB first, then the
//!   changed codes); centre u64 at 16. The view is set with
//!   `{"type":"zoom","frequency":..,"binBandwidth":..}`; the server answers
//!   with a gzipped JSON `config` whose binBandwidth it may have rounded
//!   (asked 195.3, got 200), so the lines use the config's figure.
//! - Each waterfall line: 160 columns over the view, the strongest bin under
//!   each (interpolated when zoomed in past the FFT), smoothed 1-2-1, as his.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use dial_view::uber_view::UberState;
use embassy_futures::select::{Either, select};
use embassy_net::Stack;

use crate::net::{Conn, NetErr, Server, TlsMem};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Instant, Timer};
use heapless::String;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use super::{Link, instances, uber};
use crate::{audio, shared};

pub mod owrx;

/// Receiver mode is on (the dial is its own UberSDR client).
pub static LOCAL: AtomicBool = AtomicBool::new(false);
/// OWRX Receiver mode: [`LOCAL`] on an OpenWebRX receiver
/// (`Settings::owrx_server`, see `net::Server::current`).
pub static OWRX: AtomicBool = AtomicBool::new(false);
/// The screen's input records while [`LOCAL`].
pub static IN: Channel<CriticalSectionRawMutex, (u8, i8), 32> = Channel::new();

/// Big buffers, in PSRAM (main.rs places them).
pub struct RecvMem {
    /// The receive window, see `AudioMem::rx`. 32 KB (was 16): an
    /// OpenWebRX far away (vu3knb.co.in, ~22 kB/s, mostly waterfall)
    /// came in at ~13 kB/s with 2.5-5 s stalls and the audio fell behind
    /// (2026-12-01).
    pub rx: [u8; 32768],
    pub tx: [u8; 512],
    pub frame: [u8; 8320],
    pub codes: [u8; 8192],
    pub json: [u8; 2048],
    pub inflate: DecompressorOxide,
    /// The TLS link's buffers, for a server reached over HTTPS (`net.rs`).
    pub tls: TlsMem,
}

// v2's demodulator modes, in the page's order (UberState::mode): default
// passband and the widest filter. side: b'u' upper, b'l' lower, b'b' both.
struct ModeDef {
    lo: i32,
    hi: i32,
    side: u8,
    max_w: i32,
}
const MODES: [ModeDef; 8] = [
    ModeDef { lo: -2700, hi: -50, side: b'l', max_w: 5950 },  // LSB
    ModeDef { lo: 50, hi: 2700, side: b'u', max_w: 5950 },    // USB
    ModeDef { lo: -5000, hi: 5000, side: b'b', max_w: 12000 }, // AM
    ModeDef { lo: -5000, hi: 5000, side: b'b', max_w: 12000 }, // SAM
    ModeDef { lo: -5000, hi: 5000, side: b'b', max_w: 12000 }, // NFM
    ModeDef { lo: -8000, hi: 8000, side: b'b', max_w: 16000 }, // FM
    ModeDef { lo: -200, hi: 200, side: b'b', max_w: 1000 },    // CW-L
    ModeDef { lo: -200, hi: 200, side: b'b', max_w: 1000 },    // CW-U
];
const BW_MIN: i32 = 100;
/// Zoom ladder (Hz), widest first; index 0 = the receiver's whole span.
const SPANS: [u32; 11] = [30_000_000, 10_000_000, 5_000_000, 2_000_000, 1_000_000, 500_000, 200_000, 100_000, 50_000, 20_000, 10_000];
/// v2's TUNING_STEPS.
const STEPS: [u32; 9] = [1, 10, 100, 500, 1000, 5000, 9000, 10000, 100000];
/// v2's bands (controls/dial.js), with a first-visit frequency.
const BANDS: [(u32, u32, u32); 11] = [
    (1_810_000, 2_000_000, 1_840_000),
    (3_500_000, 4_000_000, 3_700_000),
    (5_250_000, 5_450_000, 5_357_000),
    (7_000_000, 7_300_000, 7_150_000),
    (10_100_000, 10_150_000, 10_136_000),
    (14_000_000, 14_350_000, 14_200_000),
    (18_068_000, 18_168_000, 18_130_000),
    (21_000_000, 21_450_000, 21_250_000),
    (24_890_000, 24_990_000, 24_950_000),
    (28_000_000, 29_700_000, 28_500_000),
    (50_000_000, 52_000_000, 50_150_000),
];
const MIN_HZ: u32 = 10_000;
const MAX_HZ: u32 = 30_000_000;
/// Squelch: at or below this it is off (v2).
const SQL_FLOOR: i32 = -10;
const SQL_MAX: i32 = 46;
const COLS: usize = 160;

/// The receiver as the dial runs it.
struct Rx {
    tune: u32,
    center: u32,
    zoom: usize,
    follow: bool,
    mode: u8,
    /// Filter width per mode (0 = the mode's default).
    bw: [i32; 8],
    /// Fixed step, 0 = from the span.
    step: u32,
    volume: u8,
    muted: bool,
    locked: bool,
    /// Squelch threshold (dB SNR), None = off; the last one used.
    sql: Option<i32>,
    sql_last: Option<i32>,
    band_mem: [u32; 11],
    /// Lines a second the screen wants.
    rate: u8,
    /// Something to save (and since when).
    dirty_at: Option<Instant>,
    /// The view changed: send a zoom.
    view_sent: bool,
    /// Which receiver: its callsign (/api/description `receiver.callsign`).
    name: String<32>,
    /// An OpenWebRX receiver: tuning only inside its profile ([`owrx`]).
    owrx: bool,
    /// Where it may tune, and where the view may go (Hz).
    lim: (u32, u32),
    view: (u32, u32),
}

/// Tuning, mode and zoom of the other mode (Uber Receiver or OWRX
/// Receiver), kept while this one is in use: each mode comes back where it
/// was left.
#[derive(Clone, Copy)]
struct Kept {
    tune: u32,
    center: u32,
    zoom: usize,
    mode: u8,
}

impl Rx {
    fn span(&self) -> u32 {
        SPANS[self.zoom].min(self.view.1 - self.view.0)
    }

    /// The widest zoom step worth having: the last span that shows the
    /// whole receiver (index 0 on UberSDR).
    fn zoom_min(&self) -> usize {
        let w = self.view.1 - self.view.0;
        SPANS.iter().rposition(|s| *s >= w).unwrap_or(0)
    }

    fn keep(&self) -> Kept {
        Kept { tune: self.tune, center: self.center, zoom: self.zoom, mode: self.mode }
    }

    fn restore(&mut self, k: Kept) {
        (self.tune, self.center, self.zoom, self.mode) = (k.tune, k.center, k.zoom, k.mode);
    }

    /// The receiver's limits: UberSDR's HF range, or an OpenWebRX profile.
    fn set_limits(&mut self, lim: (u32, u32), view: (u32, u32)) {
        self.lim = lim;
        self.view = (view.0, view.1.max(view.0 + 1));
        self.zoom = self.zoom.max(self.zoom_min());
    }

    fn width(&self) -> i32 {
        let w = self.bw[self.mode as usize];
        let m = &MODES[self.mode as usize];
        if w > 0 { w } else { m.hi - m.lo }
    }

    fn edges(&self) -> (i32, i32) {
        let m = &MODES[self.mode as usize];
        let w = self.width();
        match m.side {
            b'u' => (m.lo, m.lo + w),
            b'l' => (m.hi - w, m.hi),
            _ => (-w / 2, w / 2),
        }
    }

    /// The fixed step, or a 1/2/5 value near span / 100 (his tune_step).
    fn tune_step(&self) -> u32 {
        if self.step > 0 {
            return self.step;
        }
        let raw = self.span() / 100;
        let mut p = 1;
        while p * 10 <= raw {
            p *= 10;
        }
        if raw >= 5 * p {
            5 * p
        } else if raw >= 2 * p {
            2 * p
        } else {
            p.max(10)
        }
    }

    fn clamp_view(&mut self) {
        let half = self.span() / 2;
        let (lo, hi) = (self.view.0 + half, self.view.1.saturating_sub(half));
        self.center = if lo >= hi { self.view.0 / 2 + self.view.1 / 2 } else { self.center.clamp(lo, hi) };
    }

    /// Tuning, filter or zoom changed: place the view, remember the band.
    fn changed(&mut self) {
        self.tune = self.tune.clamp(self.lim.0, self.lim.1.max(self.lim.0));
        if !self.follow {
            let lo = self.center as i64 - self.span() as i64 / 2;
            if (self.tune as i64) < lo || self.tune as i64 >= lo + self.span() as i64 {
                self.follow = true;
            }
        }
        if self.follow {
            self.center = self.tune;
        }
        self.clamp_view();
        if !self.owrx
            && let Some(b) = BANDS.iter().position(|b| (b.0..=b.1).contains(&self.tune))
        {
            self.band_mem[b] = self.tune;
        }
        self.view_sent = false;
        self.touched();
    }

    fn touched(&mut self) {
        self.dirty_at = Some(Instant::now());
    }

    fn set_sql(&mut self, db: i32) {
        self.sql = if db <= SQL_FLOOR { None } else { Some(db.min(SQL_MAX)) };
        if self.sql.is_some() {
            self.sql_last = self.sql;
        }
        audio::set_squelch(self.sql);
    }

    /// v2's auto squelch: the SNR now plus 3 dB.
    fn auto_sql(&mut self) {
        if let Some(s) = audio::snr() {
            self.set_sql(((s + 3.0) as i32).max(SQL_FLOOR + 1));
        }
    }

    /// One input record from the screen (his lr_send).
    fn input(&mut self, code: u8, v: i8) {
        let v = v as i32;
        match code {
            1 if !self.locked && v != 0 => {
                let step = self.tune_step() as i64;
                let c = (self.tune as i64 + step / 2) / step * step + v as i64 * step;
                self.tune = c.max(0) as u32;
                self.changed();
            }
            2 => {
                self.volume = (self.volume as i32 + v * 2).clamp(0, 100) as u8;
                if self.muted && v > 0 {
                    self.muted = false;
                }
                self.touched();
            }
            3 => self.set_zoom(self.zoom as i32 + v),
            4 => self.set_sql(self.sql.unwrap_or(SQL_FLOOR) + v),
            5 => {
                let m = &MODES[self.mode as usize];
                let step = if m.max_w > 6000 { 500 } else { 50 };
                self.bw[self.mode as usize] = (self.width() + v * step).clamp(BW_MIN, m.max_w);
                self.changed();
            }
            6 => {
                let cur = self.tune_step();
                let k = STEPS.iter().rposition(|s| *s <= cur).unwrap_or(0) as i32;
                self.step = STEPS[(k + v).clamp(0, STEPS.len() as i32 - 1) as usize];
                self.touched();
            }
            16 | 17 if !self.locked => {
                let dir = if code == 16 { 1 } else { -1 };
                self.mode = (self.mode as i32 + dir).rem_euclid(8) as u8;
                self.changed();
            }
            18 | 22 => {
                self.follow = true;
                self.changed();
            }
            20 => {
                self.muted = !self.muted;
                self.touched();
            }
            80 => {
                self.locked = !self.locked;
                self.touched();
            }
            81 => {
                if self.sql.is_some() {
                    self.set_sql(-999);
                } else if let Some(l) = self.sql_last {
                    self.set_sql(l);
                } else {
                    self.auto_sql();
                }
            }
            82 => self.auto_sql(),
            83 => self.set_zoom(self.zoom as i32 + 1),
            84 => self.set_zoom(self.zoom as i32 - 1),
            85 => self.set_zoom(0),
            96 => self.rate = (v as u8).clamp(1, 30),
            97 => {
                let c = self.center as i64 - v as i64 * self.span() as i64 / 360;
                self.center = c.max(0) as u32;
                self.follow = false;
                self.clamp_view();
                self.view_sent = false;
            }
            98 if !self.locked => {
                let f = (self.center as i64 + v as i64 * self.span() as i64 / 256).max(0);
                let step = self.tune_step() as i64;
                self.tune = ((f + step / 2) / step * step) as u32;
                self.changed();
            }
            99 => {
                self.step = 0;
                self.touched();
            }
            32..=39 if !self.locked => {
                self.mode = code - 32;
                self.changed();
            }
            // An OpenWebRX listener cannot leave the profile's span.
            48..=58 if !self.locked && !self.owrx => {
                let b = (code - 48) as usize;
                self.tune = if self.band_mem[b] != 0 { self.band_mem[b] } else { BANDS[b].2 };
                // The smallest span that shows the whole band.
                let need = (BANDS[b].1 - BANDS[b].0) * 23 / 20;
                self.zoom = SPANS.iter().rposition(|s| *s >= need).unwrap_or(0);
                self.follow = true;
                self.changed();
            }
            64..=72 => {
                self.step = STEPS[(code - 64) as usize];
                self.touched();
            }
            _ => {}
        }
    }

    fn set_zoom(&mut self, z: i32) {
        self.zoom = z.clamp(self.zoom_min() as i32, SPANS.len() as i32 - 1) as usize;
        self.changed();
    }

    /// Publish to the screen (and so to the audio session).
    fn publish(&self, live: bool) {
        let (lo, hi) = self.edges();
        let snr = audio::snr();
        let sql = self.sql;
        uber::set(|s: &mut UberState| {
            s.connected = true;
            s.valid = true;
            s.usb = false;
            s.wifi = true;
            let name = if !self.name.is_empty() {
                self.name.as_str()
            } else if self.owrx {
                "OpenWebRX"
            } else {
                NAME
            };
            if s.name.as_str() != name {
                s.name.clear();
                let _ = s.name.push_str(name);
            }
            s.freq = self.tune;
            s.mode = self.mode;
            s.snr = snr;
            s.dbfs = audio::dbfs();
            s.audio_up = audio::live() && live;
            s.sql_on = sql.is_some();
            s.sql_db = sql.map(|d| d as f32);
            s.sql_open = match (sql, snr) {
                (Some(t), Some(v)) => v >= t as f32,
                (Some(_), None) => false,
                _ => true,
            };
            s.muted = self.muted;
            s.locked = self.locked;
            s.volume = self.volume;
            s.bw_lo = lo;
            s.bw_hi = hi;
            s.step = self.tune_step();
            s.min_hz = self.lim.0;
            s.max_hz = self.lim.1;
        });
        super::update_uber(|s| {
            s.link = Link::Up;
            s.set_freq(self.tune);
            s.volume = self.volume;
        });
    }

    /// Save the tuning a few seconds after the last change.
    fn maybe_save(&mut self) {
        if let Some(at) = self.dirty_at
            && at.elapsed() > Duration::from_secs(5)
        {
            self.dirty_at = None;
            let mut st = shared::settings();
            // OWRX Receiver mode keeps its own frequency and mode.
            if self.owrx {
                if (st.owrx_hz, st.owrx_mode, st.rx_vol) != (self.tune, self.mode, self.volume) {
                    (st.owrx_hz, st.owrx_mode, st.rx_vol) = (self.tune, self.mode, self.volume);
                    shared::save_soon(st, false);
                }
                return;
            }
            if (st.rx_hz, st.rx_mode, st.rx_zoom, st.rx_vol) != (self.tune, self.mode, self.zoom as u8, self.volume) {
                (st.rx_hz, st.rx_mode, st.rx_zoom, st.rx_vol) = (self.tune, self.mode, self.zoom as u8, self.volume);
                shared::save_soon(st, false);
            }
        }
    }
}

/// Shown until the receiver's own name is known.
const NAME: &str = "UberSDR";

/// The spectrum as the server last sent it.
struct Spec {
    bins: usize,
    ref_db: f32,
    step_db: f32,
    /// Centre and bin width of the codes (from the config; the centre per frame).
    center: u64,
    bin_bw: f32,
    /// New data since the last line.
    fresh: bool,
    have: bool,
}

#[derive(Debug)]
enum End {
    Off,
    Refused,
    Closed,
    Silent,
    /// Lookup, connect, TLS handshake or I/O (`net.rs`).
    #[allow(dead_code)]
    Net(NetErr),
}

impl From<NetErr> for End {
    fn from(e: NetErr) -> Self {
        End::Net(e)
    }
}


pub async fn run(stack: Stack<'static>, mem: &'static mut RecvMem) -> ! {
    let st = shared::settings();
    let mut rx = Rx {
        tune: st.rx_hz.clamp(MIN_HZ, MAX_HZ),
        center: st.rx_hz,
        zoom: (st.rx_zoom as usize).min(SPANS.len() - 1),
        follow: true,
        mode: st.rx_mode.min(7),
        bw: [0; 8],
        step: 0,
        volume: st.rx_vol.min(100),
        muted: false,
        locked: false,
        sql: None,
        sql_last: None,
        band_mem: [0; 11],
        rate: 5,
        dirty_at: None,
        view_sent: false,
        name: String::new(),
        owrx: false,
        lim: (MIN_HZ, MAX_HZ),
        view: (0, MAX_HZ),
    };
    // The other kind's tuning (see [`Kept`]): OWRX Receiver mode's saved one.
    let mut other = Some(Kept { tune: st.owrx_hz, center: st.owrx_hz, zoom: 0, mode: st.owrx_mode.min(7) });
    drop(st);
    let mut pause = 1u64;
    // The server the receiver's name was read from (another server, another name).
    let mut named: Option<Server> = None;
    // Attempts in a row that did not last (the receiver is down or full).
    let mut fails = 0u8;
    loop {
        // Off: forward nothing, wait for Receiver mode.
        while !LOCAL.load(Ordering::Relaxed) {
            while IN.try_receive().is_ok() {}
            Timer::after(Duration::from_millis(200)).await;
        }
        // The receiver list is being fetched, or another receiver chosen.
        while instances::hold() {
            Timer::after(Duration::from_millis(100)).await;
        }
        log::info!("receiver: on, {} Hz", rx.tune);
        rx.changed();
        rx.dirty_at = None;
        rx.publish(false);
        stack.wait_config_up().await;
        // The server as the setup page has it now.
        crate::net::check_home(stack).await;
        let srv = Server::current();
        if srv.owrx != rx.owrx {
            let now = rx.keep();
            if let Some(k) = other {
                rx.restore(k);
            }
            other = Some(now);
            rx.owrx = srv.owrx;
            if !srv.owrx {
                rx.set_limits((MIN_HZ, MAX_HZ), (0, MAX_HZ));
                rx.changed();
            }
        }
        if named.as_ref() != Some(&srv) {
            rx.name.clear();
            named = Some(srv.clone());
        }
        let began = Instant::now();
        let r = if srv.owrx { owrx::session(stack, &srv, &mut rx, mem).await } else { session(stack, &srv, &mut rx, mem).await };
        if instances::hold() && LOCAL.load(Ordering::Relaxed) {
            log::info!("receiver: links closed for the receiver list");
            pause = 1;
            fails = 0;
            continue;
        }
        if !LOCAL.load(Ordering::Relaxed) {
            fails = 0;
            log::info!("receiver: off");
            uber::set(|s| {
                s.connected = false;
                s.valid = false;
                s.wifi = false;
                s.name.clear();
            });
            pause = 1;
            continue;
        }
        log::warn!("receiver: spectrum ended: {r:?}");
        // Twice in a row without getting anywhere: offer the other receivers.
        fails = if began.elapsed() < Duration::from_secs(20) { fails.saturating_add(1) } else { 0 };
        // No server set at all (a site dial, field blank): offer the list now.
        if matches!(r, Err(End::Net(crate::net::NetErr::NoServer))) && fails < 2 {
            fails = 2;
        }
        if fails == 2 {
            instances::OFFER.store(true, Ordering::Relaxed);
        }
        // Keep answering the knob (and the audio keeps playing) meanwhile.
        let until = Instant::now() + Duration::from_secs(pause);
        while Instant::now() < until && LOCAL.load(Ordering::Relaxed) && !instances::hold() {
            if let Either::First((c, v)) = select(IN.receive(), Timer::after(Duration::from_millis(100))).await {
                rx.input(c, v);
            }
            rx.publish(false);
            rx.maybe_save();
        }
        pause = (pause * 2).min(30);
    }
}

async fn session(stack: Stack<'static>, srv: &Server, rx: &mut Rx, mem: &mut RecvMem) -> Result<(), End> {
    let RecvMem { rx: rbuf, tx: tbuf, frame, codes, json, inflate, tls } = mem;
    if rx.name.is_empty()
        && let Some(n) = describe(stack, srv, rbuf, tbuf, tls, codes).await
    {
        log::info!("receiver: {n}");
        rx.name = n;
        rx.publish(false);
    }
    // The audio link's session (see `audio::current_session`): wait for it.
    let t0 = Instant::now();
    let sid = loop {
        if let Some(s) = audio::current_session() {
            break s;
        }
        if !LOCAL.load(Ordering::Relaxed) || instances::hold() {
            return Err(End::Off);
        }
        if t0.elapsed() > Duration::from_secs(8) {
            return Err(End::Refused);
        }
        Timer::after(Duration::from_millis(100)).await;
    };
    // Where the audio session is (both links must be on one server).
    let s_audio = audio::session_server();
    let srv = s_audio.as_ref().unwrap_or(srv);
    let mut sock = Conn::open(stack, srv, &mut rbuf[..], &mut tbuf[..], tls).await?;
    let host = srv.host_header();
    let mut req: String<400> = String::new();
    let _ = write!(
        req,
        "GET /ws/user-spectrum?user_session_id={sid}&mode=binary8&version=2 HTTP/1.1\r\n\
         Host: {host}\r\nUser-Agent: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a25vYi1kaWFsLXNwZWN0cg==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        audio::UA
    );
    sock.write_all(req.as_bytes()).await?;
    let mut head: heapless::Vec<u8, 512> = heapless::Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        sock.read_exact(&mut b).await?;
        if head.push(b[0]).is_err() {
            return Err(End::Refused);
        }
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        log::warn!("receiver: upgrade refused: {:?}", core::str::from_utf8(&head).unwrap_or("?"));
        return Err(End::Refused);
    }
    log::info!("receiver: spectrum socket open");

    let mut spec = Spec { bins: 0, ref_db: 0.0, step_db: 0.0, center: 15_000_000, bin_bw: 30_000_000.0 / 1024.0, fresh: false, have: false };
    let mut bin_count = 1024usize;
    rx.view_sent = false;
    let mut sent_rate = 0u8;
    let mut last_cmd = Instant::from_ticks(0);
    let mut last_ping = Instant::now();
    let mut last_frame = Instant::now();
    let mut last_line = Instant::from_ticks(0);
    let mut last_pub = Instant::from_ticks(0);
    let (mut frames, mut stat_at) = (0u32, Instant::now());
    let (mut dbg_n, mut dbg_bytes, mut dbg_last) = (0u32, 0u32, (0u8, 0u32, 0u8, 0u8));
    let res = loop {
        if !LOCAL.load(Ordering::Relaxed) || instances::hold() {
            let _ = ws_send(&mut sock, 0x8, &[]).await;
            break Err(End::Off);
        }
        // The audio link started a new session: join that one.
        if audio::current_session().as_deref() != Some(sid.as_str()) {
            break Err(End::Closed);
        }
        // Inputs first: the knob must feel immediate.
        while let Ok((c, v)) = IN.try_receive() {
            rx.input(c, v);
            last_pub = Instant::from_ticks(0);
        }
        // The view and the rate.
        if !rx.view_sent && last_cmd.elapsed() >= Duration::from_millis(120) {
            let bw = rx.span() as f32 / bin_count as f32;
            let mut m: String<96> = String::new();
            let _ = write!(m, "{{\"type\":\"zoom\",\"frequency\":{},\"binBandwidth\":{:.4}}}", rx.center, bw);
            ws_send(&mut sock, 0x1, m.as_bytes()).await?;
            rx.view_sent = true;
            last_cmd = Instant::now();
        }
        // Audio first: while it has been dropping out, the spectrum's slowest.
        let want_rate = if audio::pressure() { 1 } else { uber::WF_RATE.load(Ordering::Relaxed).max(rx.rate.min(10)) };
        if want_rate != sent_rate && last_cmd.elapsed() >= Duration::from_millis(120) {
            if want_rate == 1 || sent_rate == 1 {
                log::info!("receiver: spectrum {} (audio {})", if want_rate == 1 { "slowed" } else { "back" }, if want_rate == 1 { "dropping out" } else { "steady" });
            }
            // The server sends ~10 frames a second; its divisor thins them.
            let div = (10 / want_rate.max(1)).clamp(1, 8);
            let mut m: String<48> = String::new();
            let _ = write!(m, "{{\"type\":\"set_rate\",\"divisor\":{div}}}");
            ws_send(&mut sock, 0x1, m.as_bytes()).await?;
            sent_rate = want_rate;
            last_cmd = Instant::now();
        }
        if last_ping.elapsed() >= Duration::from_secs(20) {
            ws_send(&mut sock, 0x1, b"{\"type\":\"ping\"}").await?;
            last_ping = Instant::now();
        }

        // A frame, or 30 ms passing.
        let mut first = [0u8; 1];
        if let Either::First(r) = select(sock.read(&mut first), Timer::after(Duration::from_millis(30))).await {
            if r? == 0 {
                break Err(End::Closed);
            }
            let mut h = [0u8; 1];
            sock.read_exact(&mut h).await?;
            let opcode = first[0] & 0x0f;
            let mut len = (h[0] & 0x7f) as usize;
            if len == 126 {
                let mut l = [0u8; 2];
                sock.read_exact(&mut l).await?;
                len = u16::from_be_bytes(l) as usize;
            } else if len == 127 {
                let mut l = [0u8; 8];
                sock.read_exact(&mut l).await?;
                len = u64::from_be_bytes(l) as usize;
            }
            let keep = len.min(frame.len());
            sock.read_exact(&mut frame[..keep]).await?;
            let mut left = len - keep;
            while left > 0 {
                let mut skip = [0u8; 64];
                let n = left.min(skip.len());
                sock.read_exact(&mut skip[..n]).await?;
                left -= n;
            }
            let m = &frame[..keep];
            // What arrives, for the "silent" log line.
            dbg_n += 1;
            dbg_bytes += len as u32;
            dbg_last = (opcode, len as u32, m.first().copied().unwrap_or(0), m.get(1).copied().unwrap_or(0));
            match opcode {
                0x2 if keep == len && m.starts_with(b"SPEC") => {
                    if on_spec(m, codes, &mut spec) {
                        frames += 1;
                        last_frame = Instant::now();
                    }
                }
                0x2 if m.starts_with(&[0x1f, 0x8b]) => {
                    if let Some(n) = gunzip(m, json, inflate) {
                        on_json(&json[..n], &mut spec, &mut bin_count, rx);
                    }
                }
                0x1 => on_json(m, &mut spec, &mut bin_count, rx),
                0x8 => {
                    log::warn!("receiver: close frame: {:?}", core::str::from_utf8(&m[2.min(keep)..]).unwrap_or("?"));
                    break Err(End::Closed);
                }
                0x9 => ws_send(&mut sock, 0xA, &m[..keep.min(125)]).await?,
                _ => {}
            }
        }

        // A line, at the rate the screen wants.
        let gap = Duration::from_millis(1000 / want_rate.max(1) as u64);
        if spec.fresh && spec.have && last_line.elapsed() + Duration::from_millis(15) >= gap {
            spec.fresh = false;
            last_line = Instant::now();
            let _ = uber::LINES.try_send(line(rx, &spec, codes));
            super::CHANGED.signal(());
        }
        if last_pub.elapsed() >= Duration::from_millis(100) {
            rx.publish(true);
            last_pub = Instant::now();
        }
        rx.maybe_save();
        if last_frame.elapsed() > Duration::from_secs(10) {
            log::warn!("receiver: silent: {dbg_n} ws frames, {dbg_bytes} bytes, last (opcode, len, b0, b1) {dbg_last:?}");
            break Err(End::Silent);
        }
        if stat_at.elapsed() >= Duration::from_secs(10) {
            log::info!("receiver: {frames} spectrum frames in 10 s, {} bins", spec.bins);
            frames = 0;
            stat_at = Instant::now();
        }
    };
    // Say goodbye (see audio.rs).
    let _ = embassy_time::with_timeout(Duration::from_millis(300), ws_send(&mut sock, 0x8, &[])).await;
    sock.close().await;
    res
}

/// The receiver's callsign from `/api/description` (HTTP/1.0: no chunks).
async fn describe(
    stack: Stack<'static>,
    srv: &Server,
    rbuf: &mut [u8],
    tbuf: &mut [u8],
    tls: &mut TlsMem,
    body: &mut [u8],
) -> Option<String<32>> {
    let mut sock = Conn::open(stack, srv, rbuf, tbuf, tls).await.ok()?;
    let mut req: String<240> = String::new();
    let _ = write!(req, "GET /api/description HTTP/1.0\r\nHost: {}\r\nUser-Agent: {}\r\n\r\n", srv.host_header(), audio::UA);
    sock.write_all(req.as_bytes()).await.ok()?;
    let mut n = 0;
    while n < body.len() {
        match sock.read(&mut body[n..]).await {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    sock.abort();
    let b = &body[..n];
    let at = b.windows(11).position(|w| w == b"\"receiver\":")?;
    let k = b"\"callsign\":\"";
    let from = at + b[at..].windows(k.len()).position(|w| w == k)? + k.len();
    let len = b[from..].iter().position(|c| *c == b'"')?;
    let text = core::str::from_utf8(&b[from..from + len]).ok()?;
    let mut out: String<32> = String::new();
    for c in text.chars().filter(|c| c.is_ascii()) {
        if out.push(c).is_err() {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One SPEC frame into `codes`. False if it wasn't one we can use.
fn on_spec(m: &[u8], codes: &mut [u8], s: &mut Spec) -> bool {
    if m.len() < 24 || m[4] != 2 {
        return false;
    }
    let flags = m[5];
    let center = u64::from_le_bytes(m[16..24].try_into().unwrap_or([0; 8]));
    let body = &m[24..];
    match flags {
        0x05 => {
            if body.len() < 3 || body[2] == 0 {
                return false;
            }
            let n = (body.len() - 3).min(codes.len());
            codes[..n].copy_from_slice(&body[3..3 + n]);
            s.bins = n;
            s.ref_db = i16::from_le_bytes([body[0], body[1]]) as f32 / 100.0;
            s.step_db = body[2] as f32 / 100.0;
            s.have = true;
        }
        0x06 => {
            if !s.have || s.bins == 0 {
                return false;
            }
            let ml = s.bins.div_ceil(8);
            if body.len() < ml {
                return false;
            }
            let set: usize = body[..ml].iter().map(|b| b.count_ones() as usize).sum();
            if body.len() != ml + set {
                return false;
            }
            let mut v = ml;
            for (i, &mb) in body[..ml].iter().enumerate() {
                let mut b = mb;
                while b != 0 {
                    let idx = i * 8 + b.trailing_zeros() as usize;
                    if idx < s.bins {
                        codes[idx] = body[v];
                    }
                    v += 1;
                    b &= b - 1;
                }
            }
        }
        _ => return false,
    }
    s.center = center;
    s.fresh = true;
    true
}

/// A number after `"key":` in a small JSON text.
fn num(j: &[u8], key: &str) -> Option<f32> {
    let k = key.as_bytes();
    let at = j.windows(k.len() + 3).position(|w| w[0] == b'"' && &w[1..=k.len()] == k && w[k.len() + 1] == b'"' && w[k.len() + 2] == b':')?;
    let rest = &j[at + k.len() + 3..];
    let end = rest.iter().position(|c| !(c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'e' | b'E' | b'+'))).unwrap_or(rest.len());
    core::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

fn on_json(j: &[u8], s: &mut Spec, bin_count: &mut usize, rx: &mut Rx) {
    if j.windows(8).any(|w| w == b"\"config\"") || j.windows(8).any(|w| w == b"\"status\"") {
        if let Some(n) = num(j, "binCount") {
            *bin_count = (n as usize).clamp(16, 8192);
        }
        if let Some(bw) = num(j, "binBandwidth")
            && bw > 0.0
        {
            s.bin_bw = bw;
        }
    } else if j.windows(7).any(|w| w == b"\"error\"") {
        log::warn!("receiver: {:?}", core::str::from_utf8(&j[..j.len().min(160)]).unwrap_or("?"));
        // An expired session: start a fresh one.
        rx.view_sent = false;
    }
}

/// A gzip member (one JSON message) into `out`; its length.
fn gunzip(p: &[u8], out: &mut [u8], inf: &mut DecompressorOxide) -> Option<usize> {
    if p.len() < 18 || p[2] != 8 {
        return None;
    }
    let flg = p[3];
    let mut off = 10;
    if flg & 0x04 != 0 {
        off += 2 + u16::from_le_bytes([p[off], p[off + 1]]) as usize;
    }
    for bit in [0x08, 0x10] {
        if flg & bit != 0 {
            while off < p.len() && p[off] != 0 {
                off += 1;
            }
            off += 1;
        }
    }
    if flg & 0x02 != 0 {
        off += 2;
    }
    if off + 8 > p.len() {
        return None;
    }
    inf.init();
    let (st, _, n) = decompress(inf, &p[off..p.len() - 8], out, 0, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
    (st == miniz_oxide::inflate::TINFLStatus::Done).then_some(n)
}

/// One waterfall line over the receiver's view, as the page sends them
/// (dB = byte / 2 - 160).
fn line(rx: &Rx, s: &Spec, codes: &[u8]) -> uber::Line {
    let span = rx.span() as f32;
    let bins = s.bins as i32;
    let frame_lo = s.center as f32 - s.bins as f32 * s.bin_bw / 2.0;
    let view_lo = rx.center as f32 - span / 2.0;
    let per = span / COLS as f32;
    let bpc = per / s.bin_bw;
    let mut raw = [-200f32; COLS];
    for (x, r) in raw.iter_mut().enumerate() {
        let b0 = (view_lo + x as f32 * per - frame_lo) / s.bin_bw;
        if bpc < 1.0 {
            let c = b0 + bpc / 2.0 - 0.5;
            let i0 = libm::floorf(c) as i32;
            if i0 < 0 || i0 + 1 >= bins {
                continue;
            }
            let t = c - i0 as f32;
            let v = codes[i0 as usize] as f32 * (1.0 - t) + codes[i0 as usize + 1] as f32 * t;
            *r = s.ref_db + v * s.step_db;
        } else {
            let mut i0 = libm::floorf(b0) as i32;
            let mut i1 = libm::ceilf(b0 + bpc) as i32;
            if i1 <= i0 {
                i1 = i0 + 1;
            }
            if i1 <= 0 || i0 >= bins {
                continue;
            }
            i0 = i0.max(0);
            i1 = i1.min(bins);
            let m = codes[i0 as usize..i1 as usize].iter().copied().max().unwrap_or(0);
            *r = s.ref_db + m as f32 * s.step_db;
        }
    }
    let mut pts = [0u8; COLS];
    for x in 0..COLS {
        let c = raw[x];
        if c <= -200.0 {
            continue;
        }
        let l = if x > 0 && raw[x - 1] > -200.0 { raw[x - 1] } else { c };
        let r = if x + 1 < COLS && raw[x + 1] > -200.0 { raw[x + 1] } else { c };
        let db = (l + 2.0 * c + r) * 0.25;
        pts[x] = ((db + 160.0) * 2.0).clamp(1.0, 255.0) as u8;
    }
    uber::Line { pts, center: rx.center, span: rx.span() }
}

/// Send one masked frame.
async fn ws_send(sock: &mut Conn<'_>, opcode: u8, data: &[u8]) -> Result<(), End> {
    let mask = (Instant::now().as_ticks() as u32).wrapping_mul(2_654_435_761).to_le_bytes();
    let mut out: heapless::Vec<u8, 140> = heapless::Vec::new();
    let n = data.len().min(125);
    let _ = out.push(0x80 | opcode);
    let _ = out.push(0x80 | n as u8);
    let _ = out.extend_from_slice(&mask);
    for (i, b) in data[..n].iter().enumerate() {
        let _ = out.push(b ^ mask[i % 4]);
    }
    sock.write_all(&out).await?;
    Ok(())
}
