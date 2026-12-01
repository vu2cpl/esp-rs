//! OpenWebRX / OpenWebRX+ in Receiver mode: the dial is a listener of a
//! public or home OpenWebRX receiver, as the web page is (`openwebrx.js`).
//! Checked against OWRX+ 1.2.125 and public receivers with
//! `tools/owrx/probe.py` (2026-12-01).
//!
//! - One WebSocket, `<path>/ws/`, carries everything. The client says
//!   `SERVER DE CLIENT client=openwebrx.js type=receiver`, then
//!   `connectionproperties` (audio rates) and `dspcontrol` `start`.
//! - Text: JSON `{"type": .., "value": ..}`. `config` comes whole and then
//!   as changes (center_freq, samp_rate, start_freq, start_mod, compression);
//!   `smeter` (linear power), `clients`, `receiver_details`, and `backoff` /
//!   `sdr_error` / `demodulator_error` when it will not serve us.
//! - Binary, first byte the kind: 1 = an FFT line (IMA ADPCM, the codec
//!   reset per line, the first 10 values padding, value / 100 = dB; or f32),
//!   2 = audio at 12 kHz, 4 = HD audio (FM) at [`HD_RATE`] (asked for: 12 kHz too). The audio is IMA
//!   ADPCM with sync blocks: `SYNC`, i16 step index, i16 predictor, then
//!   1001 bytes (measured on the shack's box: SYNC every 1009 bytes).
//! - A listener tunes with `dspcontrol` params (mod, offset_freq from the
//!   centre, low_cut, high_cut, squelch_level) and only inside the current
//!   profile's span. `selectprofile` (`{"profile": "sdr|profile"}`, from
//!   the `profiles` message's ids) retunes the SDR for every listener: the
//!   menu's Band list sends it only on the shack's own box or when the dial
//!   is the only listener ([`may_switch`]).

use core::cell::RefCell;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicU8, Ordering};

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_sync::signal::Signal;

use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_time::{Duration, Instant, Timer};
use heapless::String;

use super::{End, IN, LOCAL, RecvMem, Rx, Spec, instances, line, uber};
use crate::audio;
use crate::net::{Conn, Server};

/// The audio rates asked for: 12 kHz, FM's HD audio too. At 24 kHz FM
/// came to 30 kB/s with the waterfall (12 kHz: 24.5, measured on the
/// shack's box 2026-12-01), more than the dial got through on a weak
/// Wi-Fi: the server dropped it every half minute and the audio stuttered.
const RATE: u32 = 12_000;
const HD_RATE: u32 = 12_000;
/// Data bytes after each SYNC header.
const SYNC_DATA: u16 = 1001;
/// openwebrx.js's COMPRESS_FFT_PAD_N.
const FFT_PAD: usize = 10;
/// Squelch off.
const SQL_OFF: f32 = -150.0;

const STEP: [i16; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157,
    173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707,
    1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635,
    13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const IDX: [i8; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

// ------------------------------------------------------------ bands

/// One of the receiver's profiles (the menu calls them bands).
pub struct Prof {
    /// `sdr_id|profile_id`, as `selectprofile` takes it.
    pub id: String<80>,
    pub name: String<28>,
}

struct Bands {
    list: heapless::Vec<Prof, 16>,
    /// The profile in use (`sdr_id|profile_id` from the config).
    cur: String<80>,
}

static BANDS: Mutex<CriticalSectionRawMutex, RefCell<Bands>> = Mutex::new(RefCell::new(Bands { list: heapless::Vec::new(), cur: String::new() }));
/// Listeners on the receiver now, the dial included (0 = not heard).
pub static CLIENTS: AtomicU8 = AtomicU8::new(0);
/// The menu picked this band (index into the list).
static PICK: Signal<CriticalSectionRawMutex, u8> = Signal::new();

/// The receiver's bands: (name, in use now).
pub fn bands() -> heapless::Vec<(String<28>, bool), 16> {
    BANDS.lock(|b| {
        let b = b.borrow();
        b.list.iter().map(|p| (p.name.clone(), p.id == b.cur)).collect()
    })
}

/// The band in use, by name (empty = not known yet).
pub fn band_now() -> String<28> {
    BANDS.lock(|b| {
        let b = b.borrow();
        b.list.iter().find(|p| p.id == b.cur).map(|p| p.name.clone()).unwrap_or_default()
    })
}

/// The dial may move the SDR to another band: the shack's own box, or
/// nobody else listening.
pub fn may_switch() -> bool {
    let srv = Server::current();
    // shack.env's public name (the VPN endpoint's host) reaches the box too.
    let public = crate::shack::WG_ENDPOINT.rsplit_once(':').map_or(crate::shack::WG_ENDPOINT, |(h, _)| h);
    let own = srv.host == Server::parse_owrx("").host || (!public.is_empty() && srv.host.ends_with(public));
    own || CLIENTS.load(Ordering::Relaxed) <= 1
}

/// Move the SDR to band `i` (the session sends it).
pub fn pick(i: usize) {
    PICK.signal(i as u8);
}

/// A string value and where it ends, searching from `from`.
fn text_from<'a>(j: &'a [u8], from: usize, key: &str) -> Option<(&'a str, usize)> {
    let rest = j.get(from..)?;
    let t = text(rest, key)?;
    let at = t.as_ptr() as usize - j.as_ptr() as usize;
    Some((t, at + t.len()))
}

/// The `profiles` message: every `{"id": .., "name": ..}`.
fn on_profiles(j: &[u8]) {
    let mut list: heapless::Vec<Prof, 16> = heapless::Vec::new();
    let mut at = 0;
    while let Some((id, end)) = text_from(j, at, "id") {
        let Some((name, end2)) = text_from(j, end, "name") else { break };
        let mut p = Prof { id: String::new(), name: String::new() };
        let _ = p.id.push_str(&id[..id.len().min(80)]);
        for c in name.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(28) {
            let _ = p.name.push(c);
        }
        if list.push(p).is_err() {
            break;
        }
        at = end2;
    }
    log::info!("owrx: {} bands", list.len());
    BANDS.lock(|b| b.borrow_mut().list = list);
}

/// IMA ADPCM, as openwebrx.js's ImaAdpcmCodec.
#[derive(Default)]
struct Ima {
    index: i32,
    prev: i32,
}

impl Ima {
    fn nib(&mut self, n: u8) -> i16 {
        let step = STEP[self.index as usize] as i32;
        let mut diff = step >> 3;
        if n & 1 != 0 {
            diff += step >> 2;
        }
        if n & 2 != 0 {
            diff += step >> 1;
        }
        if n & 4 != 0 {
            diff += step;
        }
        if n & 8 != 0 {
            diff = -diff;
        }
        self.prev = (self.prev + diff).clamp(-32768, 32767);
        self.index = (self.index + IDX[(n & 7) as usize] as i32).clamp(0, 88);
        self.prev as i16
    }
}

#[derive(Clone, Copy)]
enum Phase {
    /// Looking for `SYNC` (this many bytes of it matched).
    Seek(u8),
    /// The header after it (this many bytes read).
    Head(u8),
    /// ADPCM bytes left before the next SYNC.
    Data(u16),
}

/// The audio's ADPCM with sync blocks (openwebrx.js decodeWithSync), a byte
/// at a time, so a block may straddle frames.
struct SyncAdpcm {
    ima: Ima,
    phase: Phase,
    head: [u8; 4],
}

impl SyncAdpcm {
    fn new() -> Self {
        Self { ima: Ima::default(), phase: Phase::Seek(0), head: [0; 4] }
    }

    fn feed(&mut self, data: &[u8]) {
        for &b in data {
            match self.phase {
                Phase::Seek(n) => {
                    let n = if b == b"SYNC"[n as usize] { n + 1 } else if b == b'S' { 1 } else { 0 };
                    self.phase = if n == 4 { Phase::Head(0) } else { Phase::Seek(n) };
                }
                Phase::Head(k) => {
                    self.head[k as usize] = b;
                    self.phase = if k == 3 {
                        let h = &self.head;
                        self.ima.index = (i16::from_le_bytes([h[0], h[1]]) as i32).clamp(0, 88);
                        self.ima.prev = i16::from_le_bytes([h[2], h[3]]) as i32;
                        Phase::Data(SYNC_DATA)
                    } else {
                        Phase::Head(k + 1)
                    };
                }
                Phase::Data(left) => {
                    audio::feed_push(self.ima.nib(b & 0x0f));
                    audio::feed_push(self.ima.nib(b >> 4));
                    self.phase = if left <= 1 { Phase::Seek(0) } else { Phase::Data(left - 1) };
                }
            }
        }
    }
}

/// What the server told us about itself.
struct Cfg {
    center: u32,
    samp_rate: u32,
    start_freq: u32,
    start_mode: Option<u8>,
    fft_adpcm: bool,
    audio_adpcm: bool,
    /// Limits set from these (a change of profile sets them again).
    applied: (u32, u32),
}

/// What the demodulator was last told.
#[derive(PartialEq, Clone, Copy)]
struct Dsp {
    offset: i32,
    mode: u8,
    lo: i32,
    hi: i32,
    sql: i32,
}

pub(super) async fn session(stack: Stack<'static>, srv: &Server, rx: &mut Rx, mem: &mut RecvMem) -> Result<(), End> {
    // Disconnected from the menu: no link until a touch brings it back.
    while crate::radio::released() {
        if !LOCAL.load(Ordering::Relaxed) || instances::hold() {
            return Err(End::Off);
        }
        while IN.try_receive().is_ok() {}
        rx.publish(false);
        Timer::after(Duration::from_millis(200)).await;
    }
    // The UberSDR audio task lets go of the player first.
    let t0 = Instant::now();
    while audio::uber_busy() && t0.elapsed() < Duration::from_secs(5) {
        Timer::after(Duration::from_millis(50)).await;
    }
    let RecvMem { rx: rbuf, tx: tbuf, frame, codes, tls, .. } = mem;
    let mut sock = Conn::open(stack, srv, &mut rbuf[..], &mut tbuf[..], tls).await?;
    // A box behind a proxy may send plain-HTTP visitors on to HTTPS (the
    // list has some as http://): follow it once, same host and port.
    if upgrade(&mut sock, srv, frame).await? {
        sock.close().await;
        let mut s2 = srv.clone();
        s2.tls = true;
        log::info!("owrx: {} wants HTTPS, going there", srv.host);
        sock = Conn::open(stack, &s2, &mut rbuf[..], &mut tbuf[..], tls).await?;
        if upgrade(&mut sock, &s2, frame).await? {
            return Err(End::Refused);
        }
    }
    ws_text(&mut sock, frame, b"SERVER DE CLIENT client=openwebrx.js type=receiver").await?;
    let n = {
        let mut m = Buf { b: &mut frame[..], n: 0 };
        let _ = write!(m, "{{\"type\":\"connectionproperties\",\"params\":{{\"output_rate\":{RATE},\"hd_output_rate\":{HD_RATE}}}}}");
        m.n
    };
    ws_send(&mut sock, frame, 0x1, n).await?;
    ws_text(&mut sock, frame, b"{\"type\":\"dspcontrol\",\"action\":\"start\"}").await?;
    log::info!("owrx: connected to {}{}", srv.host, srv.path);

    BANDS.lock(|b| {
        let mut b = b.borrow_mut();
        b.list.clear();
        b.cur.clear();
    });
    CLIENTS.store(0, Ordering::Relaxed);
    PICK.reset();
    let res = run(&mut sock, rx, frame, codes).await;
    audio::feed_end();
    let _ = embassy_time::with_timeout(Duration::from_millis(300), ws_send(&mut sock, frame, 0x8, 0)).await;
    sock.close().await;
    res
}

async fn run(sock: &mut Conn<'_>, rx: &mut Rx, frame: &mut [u8], codes: &mut [u8]) -> Result<(), End> {
    let mut cfg = Cfg { center: 0, samp_rate: 0, start_freq: 0, start_mode: None, fft_adpcm: true, audio_adpcm: true, applied: (0, 0) };
    let mut spec = Spec { bins: 0, ref_db: -160.0, step_db: 0.5, center: 0, bin_bw: 1.0, fresh: false, have: false };
    let mut sa = SyncAdpcm::new();
    let mut sa_hd = SyncAdpcm::new();
    let mut sent: Option<Dsp> = None;
    let mut last_cmd = Instant::from_ticks(0);
    let mut last_fft = Instant::now();
    let mut last_line = Instant::from_ticks(0);
    let mut last_pub = Instant::from_ticks(0);
    // Audio: started, arrival gaps (as audio.rs), S-meter and its floor.
    let mut audio_on = false;
    let mut last_audio = Instant::now();
    let (mut jit_now, mut jit_prev, mut jit_at) = (0u32, 0u32, Instant::now());
    let mut level: Option<f32> = None;
    let mut floor: Option<f32> = None;
    let (mut ffts, mut audios, mut stat_at) = (0u32, 0u32, Instant::now());
    loop {
        if !LOCAL.load(Ordering::Relaxed) || instances::hold() {
            return Err(End::Off);
        }
        if crate::radio::released() {
            log::info!("owrx: released");
            return Err(End::Closed);
        }
        // Another server chosen on the setup page or in the list.
        if !Server::current().owrx {
            return Err(End::Closed);
        }
        while let Ok((c, v)) = IN.try_receive() {
            rx.input(c, v);
            last_pub = Instant::from_ticks(0);
        }
        // A band picked in the menu: move the SDR (checked there and again here).
        if let Some(i) = PICK.try_take()
            && may_switch()
        {
            let id = BANDS.lock(|b| b.borrow().list.get(i as usize).map(|p| p.id.clone()));
            if let Some(id) = id {
                let mut m = Buf { b: &mut frame[..], n: 0 };
                let _ = write!(m, "{{\"type\":\"selectprofile\",\"params\":{{\"profile\":\"{id}\"}}}}");
                let len = m.n;
                ws_send(sock, frame, 0x1, len).await?;
                log::info!("owrx: band {id}");
            }
        }
        // Tune the demodulator once the server's centre is known.
        if cfg.center != 0 && last_cmd.elapsed() >= Duration::from_millis(100) {
            let (lo, hi) = edges(rx);
            let sql = match (rx.sql, floor) {
                (Some(t), Some(f)) => (f + t as f32) as i32,
                (Some(t), None) => -100 + t,
                _ => SQL_OFF as i32,
            };
            let want = Dsp { offset: rx.tune as i32 - cfg.center as i32, mode: rx.mode, lo, hi, sql };
            if sent != Some(want) {
                let mut m = Buf { b: &mut frame[..], n: 0 };
                let _ = write!(
                    m,
                    "{{\"type\":\"dspcontrol\",\"params\":{{\"mod\":\"{}\",\"offset_freq\":{},\"low_cut\":{},\"high_cut\":{},\"squelch_level\":{}}}}}",
                    mod_name(rx.mode),
                    want.offset,
                    lo,
                    hi,
                    sql
                );
                let len = m.n;
                ws_send(sock, frame, 0x1, len).await?;
                // A new frequency: the old floor no longer applies.
                if sent.is_none_or(|s| s.offset != want.offset || s.mode != want.mode) {
                    floor = None;
                }
                sent = Some(want);
                last_cmd = Instant::now();
            }
        }

        let mut first = [0u8; 1];
        if let Either::First(r) = select(sock.read(&mut first), Timer::after(Duration::from_millis(30))).await {
            if r? == 0 {
                return Err(End::Closed);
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
            // A ping: answered with its own data, which is at frame[0..].
            if opcode == 0x9 {
                ws_send(sock, frame, 0xA, keep.min(125)).await?;
                continue;
            }
            match opcode {
                0x2 if !m.is_empty() => match m[0] {
                    // Audio first: while it has been dropping out, the FFT
                        // lines are read and dropped (the server has no
                        // per-listener waterfall rate to lower).
                    1 if cfg.center != 0 && audio::pressure() => {
                        last_fft = Instant::now();
                    }
                    1 if cfg.center != 0 => {
                        if fft(&m[1..], cfg.fft_adpcm, codes, &mut spec) {
                            spec.center = cfg.center as u64;
                            spec.bin_bw = cfg.samp_rate as f32 / spec.bins as f32;
                            ffts += 1;
                            last_fft = Instant::now();
                        }
                    }
                    k @ (2 | 4) => {
                        let rate = if k == 4 { HD_RATE } else { RATE };
                        if !audio_on {
                            audio::feed_start(rate);
                            audio_on = true;
                        } else {
                            audio::feed_rate(rate);
                            jit_now = jit_now.max(last_audio.elapsed().as_millis() as u32);
                        }
                        if jit_at.elapsed() >= Duration::from_secs(10) {
                            audio::feed_jitter(jit_now.max(jit_prev));
                            (jit_prev, jit_now, jit_at) = (jit_now, 0, Instant::now());
                        }
                        last_audio = Instant::now();
                        audios += 1;
                        let body = &m[1..];
                        if cfg.audio_adpcm {
                            if k == 4 { sa_hd.feed(body) } else { sa.feed(body) }
                        } else {
                            for s in body.chunks_exact(2) {
                                audio::feed_push(i16::from_le_bytes([s[0], s[1]]));
                            }
                        }
                    }
                    _ => {}
                },
                0x1 if keep == len => {
                    if let Some(e) = on_text(m, &mut cfg, rx, &mut level, &mut floor) {
                        return Err(e);
                    }
                }
                0x1 => log::warn!("owrx: a {len} B message, {keep} B kept"),
                0x8 => {
                    log::warn!("owrx: close frame: {:?}", core::str::from_utf8(&m[2.min(keep)..]).unwrap_or("?"));
                    return Err(End::Closed);
                }
                _ => {}
            }
        }

        let want_rate = uber::WF_RATE.load(Ordering::Relaxed).max(rx.rate.min(10));
        let gap = Duration::from_millis(1000 / want_rate.max(1) as u64);
        if spec.fresh && spec.have && last_line.elapsed() + Duration::from_millis(15) >= gap {
            spec.fresh = false;
            last_line = Instant::now();
            let _ = uber::LINES.try_send(line(rx, &spec, codes));
            crate::radio::CHANGED.signal(());
        }
        if last_pub.elapsed() >= Duration::from_millis(100) {
            let snr = match (level, floor) {
                (Some(l), Some(f)) => Some(l - f),
                _ => None,
            };
            audio::feed_meter(snr, level);
            rx.publish(true);
            last_pub = Instant::now();
        }
        rx.maybe_save();
        if last_fft.elapsed() > Duration::from_secs(10) {
            log::warn!("owrx: silent ({} Hz centre)", cfg.center);
            return Err(End::Silent);
        }
        if stat_at.elapsed() >= Duration::from_secs(10) {
            log::info!("owrx: {ffts} fft lines, {audios} audio frames in 10 s, {} bins", spec.bins);
            (ffts, audios, stat_at) = (0, 0, Instant::now());
        }
    }
}

/// The passband to ask for: the dial's filter, FM at broadcast width.
fn edges(rx: &Rx) -> (i32, i32) {
    if rx.mode == 5 { (-75_000, 75_000) } else { rx.edges() }
}

/// OpenWebRX's name for the dial's mode (UberState::mode order). Plain
/// OpenWebRX has no SAM: AM it is.
fn mod_name(m: u8) -> &'static str {
    match m {
        0 => "lsb",
        1 => "usb",
        4 => "nfm",
        5 => "wfm",
        6 | 7 => "cw",
        _ => "am",
    }
}

fn mode_of(name: &str) -> Option<u8> {
    Some(match name {
        "lsb" => 0,
        "usb" => 1,
        "am" => 2,
        "sam" => 3,
        "nfm" => 4,
        "wfm" => 5,
        "cw" => 7,
        _ => return None,
    })
}

/// One FFT line into `codes` as dB codes (dB = code / 2 - 160).
fn fft(body: &[u8], adpcm: bool, codes: &mut [u8], s: &mut Spec) -> bool {
    let code = |db: f32| ((db + 160.0) * 2.0).clamp(0.0, 255.0) as u8;
    let mut n = 0;
    if adpcm {
        let mut ima = Ima::default();
        let mut i = 0usize;
        for &b in body {
            for nib in [b & 0x0f, b >> 4] {
                let v = ima.nib(nib);
                if i >= FFT_PAD && n < codes.len() {
                    codes[n] = code(v as f32 / 100.0);
                    n += 1;
                }
                i += 1;
            }
        }
    } else {
        for c in body.chunks_exact(4) {
            if n == codes.len() {
                break;
            }
            codes[n] = code(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            n += 1;
        }
    }
    if n < 16 {
        return false;
    }
    s.bins = n;
    s.have = true;
    s.fresh = true;
    true
}

/// A text message. Some(end) when the server will not serve us.
fn on_text(j: &[u8], cfg: &mut Cfg, rx: &mut Rx, level: &mut Option<f32>, floor: &mut Option<f32>) -> Option<End> {
    if !j.starts_with(b"{") {
        // "CLIENT DE SERVER server=openwebrx version=.."
        log::info!("owrx: {}", core::str::from_utf8(&j[..j.len().min(80)]).unwrap_or("?"));
        return None;
    }
    let kind = text(j, "type").unwrap_or("");
    match kind {
        "config" => {
            if let Some(v) = num(j, "center_freq") {
                cfg.center = v as u32;
            }
            if let Some(v) = num(j, "samp_rate") {
                cfg.samp_rate = v as u32;
            }
            if let Some(v) = num(j, "start_freq") {
                cfg.start_freq = v as u32;
            }
            if let Some(m) = text(j, "start_mod") {
                cfg.start_mode = mode_of(m);
            }
            if let Some(c) = text(j, "fft_compression") {
                cfg.fft_adpcm = c == "adpcm";
            }
            if let Some(c) = text(j, "audio_compression") {
                cfg.audio_adpcm = c == "adpcm";
            }
            if let (Some(sdr), Some(prof)) = (text(j, "sdr_id"), text(j, "profile_id")) {
                BANDS.lock(|b| {
                    let mut b = b.borrow_mut();
                    b.cur.clear();
                    let _ = write!(b.cur, "{sdr}|{prof}");
                });
            }
            if cfg.center != 0 && cfg.samp_rate != 0 && cfg.applied != (cfg.center, cfg.samp_rate) {
                cfg.applied = (cfg.center, cfg.samp_rate);
                let (c, half) = (cfg.center, cfg.samp_rate / 2);
                let reach = cfg.samp_rate / 20 * 9;
                rx.set_limits((c.saturating_sub(reach), c + reach), (c.saturating_sub(half), c + half));
                log::info!("owrx: profile {} Hz +/- {} Hz", c, reach);
                // Out of this profile's span: its start frequency and mode.
                if !(rx.lim.0..=rx.lim.1).contains(&rx.tune) {
                    rx.tune = if (rx.lim.0..=rx.lim.1).contains(&cfg.start_freq) { cfg.start_freq } else { c };
                    if let Some(m) = cfg.start_mode {
                        rx.mode = m;
                    }
                    rx.zoom = rx.zoom_min();
                }
                rx.follow = true;
                rx.changed();
                rx.dirty_at = None;
            }
        }
        "smeter" => {
            if let Some(v) = num(j, "value")
                && v > 0.0
            {
                let db = 10.0 * libm::log10f(v);
                *level = Some(db);
                // The noise floor: follows the S-meter down at once, up slowly.
                *floor = Some(match *floor {
                    Some(f) if db > f => f + 0.05,
                    _ => db,
                });
            }
        }
        "receiver_details" => {
            if let Some(n) = text(j, "receiver_name") {
                rx.name.clear();
                for c in n.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(24) {
                    let _ = rx.name.push(c);
                }
                log::info!("owrx: receiver {}", rx.name);
            }
        }
        "clients" => {
            if let Some(n) = num(j, "value") {
                log::info!("owrx: {} listening", n as u32);
                CLIENTS.store((n as u32).min(255) as u8, Ordering::Relaxed);
            }
        }
        "profiles" => on_profiles(j),
        "backoff" | "sdr_error" | "demodulator_error" => {
            log::warn!("owrx: {}", core::str::from_utf8(&j[..j.len().min(160)]).unwrap_or("?"));
            if kind != "demodulator_error" {
                return Some(End::Refused);
            }
        }
        _ => {}
    }
    None
}

/// Where a key's value starts: after `"key"`, spaces, `:` and spaces
/// (Python's json.dumps puts a space after the colon).
fn val<'a>(j: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let k = key.as_bytes();
    let mut from = 0;
    while from + k.len() + 2 <= j.len() {
        let at = from + j[from..].windows(k.len() + 2).position(|w| w[0] == b'"' && &w[1..=k.len()] == k && w[k.len() + 1] == b'"')?;
        let mut r = &j[at + k.len() + 2..];
        while let [b' ', rest @ ..] = r {
            r = rest;
        }
        if let [b':', rest @ ..] = r {
            r = rest;
            while let [b' ', rest @ ..] = r {
                r = rest;
            }
            return Some(r);
        }
        from = at + 1;
    }
    None
}

fn num(j: &[u8], key: &str) -> Option<f32> {
    let r = val(j, key)?;
    let end = r.iter().position(|c| !(c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'e' | b'E' | b'+'))).unwrap_or(r.len());
    core::str::from_utf8(&r[..end]).ok()?.parse().ok()
}

fn text<'a>(j: &'a [u8], key: &str) -> Option<&'a str> {
    let r = val(j, key)?.strip_prefix(b"\"")?;
    let end = r.iter().position(|c| *c == b'"')?;
    core::str::from_utf8(&r[..end]).ok()
}

/// `write!` into a byte buffer.
struct Buf<'a> {
    b: &'a mut [u8],
    n: usize,
}

impl core::fmt::Write for Buf<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.n + s.len();
        if end > self.b.len() {
            return Err(core::fmt::Error);
        }
        self.b[self.n..end].copy_from_slice(s.as_bytes());
        self.n = end;
        Ok(())
    }
}

/// Send one masked frame (up to 400 bytes) whose data is at `buf[..n]`,
/// built in place in `buf` (PSRAM) and written in ONE piece. Sent in
/// 32-byte pieces (to keep it off core 0's stack), proxies in front of
/// HTTPS receivers (rf.siritech.net, rxhb.hmpepca.com) dropped the link
/// right after the upgrade; whole frames work (tested from the Mac,
/// 2026-12-01).
async fn ws_send(sock: &mut Conn<'_>, buf: &mut [u8], opcode: u8, n: usize) -> Result<(), End> {
    let mask = (Instant::now().as_ticks() as u32).wrapping_mul(2_654_435_761).to_le_bytes();
    let n = n.min(400).min(buf.len() - 8);
    let hl = if n < 126 { 2 } else { 4 };
    // The data moves up to make room for the header in front of it.
    buf.copy_within(..n, hl + 4);
    buf[0] = 0x80 | opcode;
    if n < 126 {
        buf[1] = 0x80 | n as u8;
    } else {
        buf[1] = 0x80 | 126;
        buf[2..4].copy_from_slice(&(n as u16).to_be_bytes());
    }
    buf[hl..hl + 4].copy_from_slice(&mask);
    for (i, b) in buf[hl + 4..hl + 4 + n].iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    sock.write_all(&buf[..hl + 4 + n]).await?;
    Ok(())
}

/// The WebSocket upgrade. Ok(true): the server sends us to https://.
/// The request and the reply's head go through `frame` (PSRAM): held
/// across awaits on the task's own buffers they came off core 0's stack
/// (the task's future lives in .bss), and 1.4 KB more of it overflowed
/// that stack at boot (2026-12-01).
async fn upgrade(sock: &mut Conn<'_>, srv: &Server, frame: &mut [u8]) -> Result<bool, End> {
    let n = {
        let mut w = Buf { b: &mut frame[..], n: 0 };
        let _ = write!(
            w,
            "GET {}/ws/ HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: a25vYi1kaWFsLW93cngxMg==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            srv.path,
            srv.host_header(),
            audio::UA
        );
        w.n
    };
    sock.write_all(&frame[..n]).await?;
    let mut n = 0;
    while !frame[..n].ends_with(b"\r\n\r\n") {
        if n == 2048 {
            return Err(End::Refused);
        }
        sock.read_exact(&mut frame[n..n + 1]).await?;
        n += 1;
    }
    if frame[..n].starts_with(b"HTTP/1.1 101") {
        return Ok(false);
    }
    let head = core::str::from_utf8(&frame[..n]).unwrap_or("");
    if !srv.tls && head.get(9..10) == Some("3") && head.contains("Location: https://") {
        return Ok(true);
    }
    log::warn!("owrx: upgrade refused: {:?}", head.get(..n.min(120)).unwrap_or("?"));
    Err(End::Refused)
}

/// A fixed text message, copied into `buf` and sent.
async fn ws_text(sock: &mut Conn<'_>, buf: &mut [u8], s: &[u8]) -> Result<(), End> {
    buf[..s.len()].copy_from_slice(s);
    ws_send(sock, buf, 0x1, s.len()).await
}
