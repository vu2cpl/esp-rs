//! UberSDR audio on the dial's own speaker.
//!
//! While the UberSDR page is connected (USB or Bluetooth, [`crate::radio::uber`])
//! and the dial shows UberSDR (not the Flex),
//! the dial opens its own audio session to the UberSDR server over Wi-Fi,
//! tuned to the page's frequency, mode and filter, and follows the page's
//! volume and mute.
//!
//! - Session: `POST /connection` with a fresh `user_session_id`, then the
//!   WebSocket `/ws?frequency=..&mode=..&bandwidthLow=..&bandwidthHigh=..
//!   &user_session_id=..&format=pcm-zstd&version=3`; retuned with
//!   `{"type":"tune",...}` text messages, as madpsy's dial does (ubersdr_dial
//!   `src/app/audio.cpp`). `pcm-zstd` (the v2 page's lossless option) instead
//!   of Opus: no Opus decoder needed, ~27 kB/s at 12 kHz mono.
//! - Frame: one zstd frame; inside, a little-endian header (magic 0x5043 full,
//!   37 bytes for version >= 2, rate u32 at 20, channels u8 at 24; or magic
//!   0x504D minimal, 13 bytes) and then big-endian i16 samples.
//! - Output: the board's PCM5100A DAC on I2S1 (I2S0 is the mic's: only it
//!   has the PDM filter) (BCK GPIO3, WS GPIO45, DATA
//!   GPIO42; GPIO46 low = mute), 48 kHz stereo with 32-bit slots (BCK = 64 fs
//!   for the DAC's PLL, as madpsy's dial), linear interpolation up from the
//!   stream's rate. A ~300 ms buffer rides over Wi-Fi gaps.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicUsize, Ordering};

use embassy_futures::select::{Either, select};
use embassy_net::Stack;

use crate::net::{Conn, NetErr, Server, TlsMem};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::{
    dma_tx_stream_buffer,
    gpio::{Level, Output, OutputConfig},
    i2s::master::{Channels, DataFormat, I2s, TdmConfig},
    peripherals::{DMA_CH1, GPIO3, GPIO42, GPIO45, GPIO46, I2S1},
    time::Rate,
};
use heapless::String;

use crate::radio::uber;


/// Sent with /connection and the WebSocket: the server refuses a session
/// whose /connection carried no User-Agent ("Invalid session", websocket.go).
pub const UA: &str = "VU2CPL-ESP-Dial/0.1";

/// A server text message that is worth a log line.
const ERR: &[u8] = b"\"type\":\"error\"";

/// Output rate. 24 kHz since 2026-11-26 (48 before): the same DMA buffer
/// then holds 64 ms, and a 16 KB TLS record takes this chip ~40 ms to
/// decrypt in software, during which nothing refills it. The sources are
/// 12 kHz (UberSDR) and 24 kHz (Flex).
const OUT_RATE: u32 = 24_000;
/// Ring capacity, in input samples (5 s at 12 kHz, 2.5 s at 24 kHz): room
/// for audio that arrives a second at a time (see `JITTER_MS`).
pub const RING: usize = 60_000;
/// How unevenly the audio arrives: the longest wait between two frames in
/// the last 10-20 s, ms. Over UberSDR's tunnel the audio comes as one
/// 16 KB TLS record about every 1.0-1.4 s (measured 2026-11-26); on the
/// LAN it trickles. The player keeps enough in hand to cover it.
static JITTER_MS: AtomicU32 = AtomicU32::new(0);

/// Buffers that live in PSRAM (main.rs places them): core 0's stack is
/// what .bss leaves over.
pub struct AudioMem {
    pub ring: [i16; RING],
    /// The TCP receive buffer is also the receive window: 4 KB was fine on
    /// the LAN, but with a quarter-second round trip to UberSDR's tunnel it
    /// let only ~16 kB/s through, less than the audio's 26 kB/s; the server
    /// then sent it a second at a time in 16 KB records (2026-11-26).
    pub rx: [u8; 32768],
    pub tx: [u8; 512],
    pub frame: [u8; 2048],
    pub pcm: [u8; 4096],
    /// The TLS link's buffers, for a server reached over HTTPS (`net.rs`).
    pub tls: TlsMem,
}

// ---------------------------------------------------------------- ring
// One writer (the network task), one reader (the I2S task), both on core 0.
static BUF: AtomicPtr<i16> = AtomicPtr::new(core::ptr::null_mut());
static WR: AtomicUsize = AtomicUsize::new(0);
static RD: AtomicUsize = AtomicUsize::new(0);
/// The stream's sample rate (from the frame header).
static RATE: AtomicU32 = AtomicU32::new(12_000);
/// A session is streaming.
static LIVE: AtomicBool = AtomicBool::new(false);
/// SNR and baseband power (dB, f32 bits; NaN = none) from the v3 header.
static SNR: AtomicU32 = AtomicU32::new(0x7fc0_0000);
static DBFS: AtomicU32 = AtomicU32::new(0x7fc0_0000);
/// Squelch threshold (dB SNR; -999 = off) and whether the session has it.
static SQUELCH: AtomicI32 = AtomicI32::new(-999);
static SQUELCH_SENT: AtomicBool = AtomicBool::new(false);

fn opt(a: &AtomicU32) -> Option<f32> {
    let v = f32::from_bits(a.load(Ordering::Relaxed));
    (!v.is_nan()).then_some(v)
}

/// The stream's SNR now (Receiver mode shows it and auto squelch uses it).
pub fn snr() -> Option<f32> {
    if LIVE.load(Ordering::Relaxed) { opt(&SNR) } else { None }
}

pub fn dbfs() -> Option<f32> {
    if LIVE.load(Ordering::Relaxed) { opt(&DBFS) } else { None }
}

/// A session is streaming.
pub fn live() -> bool {
    LIVE.load(Ordering::Relaxed)
}

/// Another source has the ring (0 = none, else its fixed volume in
/// percent): the mic test's recording, or the Flex's audio in TRX mode.
static EXT: AtomicU32 = AtomicU32::new(0);

/// Give the ring to another source at `rate`, played at `volume` percent.
pub fn ext_start(rate: u32, volume: u32) {
    flush();
    set_rate(rate);
    EXT.store(volume.clamp(1, 100), Ordering::Relaxed);
}

/// Queue one sample (dropped when the ring is full).
pub fn ext_push(s: i16) {
    push(s);
}

pub fn ext_on() -> bool {
    EXT.load(Ordering::Relaxed) != 0
}

pub fn ext_end() {
    EXT.store(0, Ordering::Relaxed);
    flush();
}

pub fn clip_start(rate: u32) {
    ext_start(rate, 70);
}

/// Queue one sample; false while 0.4 s is queued (more, and the player's
/// catch-up for network bursts would throw the excess away).
pub fn clip_push(s: i16) -> bool {
    if level() >= RATE.load(Ordering::Relaxed) as usize * 2 / 5 {
        return false;
    }
    push(s);
    true
}

pub fn clip_left() -> usize {
    level()
}

pub fn clip_end() {
    ext_end();
}

/// When the player last ran dry while playing (seconds since boot, 0 =
/// never): see [`pressure`].
static DRY_AT: AtomicU32 = AtomicU32::new(0);
/// How long after a dropout the waterfalls stay slowed.
const PRESSURE_SECS: u32 = 20;

/// Audio comes first: the player ran dry in the last [`PRESSURE_SECS`].
/// The waterfalls then slow down or pause (UberSDR's spectrum rate, the
/// Flex panadapter's fps, OpenWebRX's FFT decoding), so the bytes and the
/// time go to the audio.
pub fn pressure() -> bool {
    let at = DRY_AT.load(Ordering::Relaxed);
    at != 0 && (Instant::now().as_secs() as u32).saturating_sub(at) < PRESSURE_SECS
}

/// The UberSDR audio task has a session (until it has let go of [`LIVE`]).
static UBER_BUSY: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------- feed
// Another receiver's audio (OpenWebRX, `radio/receiver/owrx.rs`) in place of
// the UberSDR session: the same player, at the screen's volume.

/// The UberSDR session still holds the player.
pub fn uber_busy() -> bool {
    UBER_BUSY.load(Ordering::Relaxed)
}

/// Start a stream at `rate`.
pub fn feed_start(rate: u32) {
    flush();
    set_rate(rate);
    SNR.store(f32::NAN.to_bits(), Ordering::Relaxed);
    DBFS.store(f32::NAN.to_bits(), Ordering::Relaxed);
    JITTER_MS.store(0, Ordering::Relaxed);
    LIVE.store(true, Ordering::Relaxed);
}

/// The stream's rate changed (OpenWebRX's FM comes at the HD rate).
pub fn feed_rate(rate: u32) {
    if MEDIA.load(Ordering::Relaxed) {
        SAVED_RATE.store(rate, Ordering::Relaxed);
    } else if RATE.swap(rate, Ordering::Relaxed) != rate {
        flush();
    }
}

pub fn feed_push(s: i16) {
    push(s);
}

/// SNR and level (dB) for the screen and auto squelch.
pub fn feed_meter(snr: Option<f32>, db: Option<f32>) {
    SNR.store(snr.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
    DBFS.store(db.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
}

/// The longest wait between frames lately, ms (see [`JITTER_MS`]).
pub fn feed_jitter(ms: u32) {
    JITTER_MS.store(ms, Ordering::Relaxed);
}

pub fn feed_end() {
    LIVE.store(false, Ordering::Relaxed);
    flush();
}

/// The server's audio gate (Receiver mode's squelch): None = open.
pub fn set_squelch(db: Option<i32>) {
    let v = db.unwrap_or(-999);
    if SQUELCH.swap(v, Ordering::Relaxed) != v {
        SQUELCH_SENT.store(false, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- media
// The music player (`crate::media`, from the microSD card). While it plays
// it has the speaker: the other sources keep running, but their samples
// are dropped and their rate changes are kept for later. Pause or stop it
// and the radio is heard again.

static MEDIA: AtomicBool = AtomicBool::new(false);
/// The player's volume, percent.
static MEDIA_VOL: AtomicU32 = AtomicU32::new(50);
/// The other sources' rate while the player has the ring.
static SAVED_RATE: AtomicU32 = AtomicU32::new(12_000);
/// How much the player keeps queued, ms: under the 500 ms at which the
/// output starts playing faster to catch up (`Out::fill`).
const MEDIA_MS: usize = 450;

/// The player takes the speaker, at `rate` (a new track: what was queued is
/// dropped).
pub fn media_start(rate: u32) {
    if !MEDIA.swap(true, Ordering::Relaxed) {
        SAVED_RATE.store(RATE.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    RATE.store(rate, Ordering::Relaxed);
    flush_raw();
}

/// Room for `n` more samples (the player decodes a frame at a time).
pub fn media_room(n: usize) -> bool {
    level() + n <= RATE.load(Ordering::Relaxed) as usize * MEDIA_MS / 1000
}

pub fn media_push(s: i16) {
    push_raw(s);
}

/// Samples queued and not yet played.
pub fn media_queued() -> usize {
    level()
}

pub fn media_volume(pct: u32) {
    MEDIA_VOL.store(pct.min(100), Ordering::Relaxed);
}

pub fn media_vol() -> u32 {
    MEDIA_VOL.load(Ordering::Relaxed)
}

/// The player has the speaker.
pub fn media_on() -> bool {
    MEDIA.load(Ordering::Relaxed)
}

/// The player lets the speaker go: the other sources are heard again.
pub fn media_end() {
    if MEDIA.swap(false, Ordering::Relaxed) {
        RATE.store(SAVED_RATE.load(Ordering::Relaxed), Ordering::Relaxed);
        flush_raw();
    }
}

/// A source other than the player sets the rate.
fn set_rate(rate: u32) {
    if MEDIA.load(Ordering::Relaxed) {
        SAVED_RATE.store(rate, Ordering::Relaxed);
    } else {
        RATE.store(rate, Ordering::Relaxed);
    }
}

fn level() -> usize {
    WR.load(Ordering::Acquire).wrapping_sub(RD.load(Ordering::Acquire))
}

/// A sample from a source other than the player (dropped while it plays).
fn push(s: i16) {
    if !MEDIA.load(Ordering::Relaxed) {
        push_raw(s);
    }
}

fn push_raw(s: i16) {
    let p = BUF.load(Ordering::Relaxed);
    let w = WR.load(Ordering::Relaxed);
    if p.is_null() || w.wrapping_sub(RD.load(Ordering::Acquire)) >= RING {
        return; // full: drop (the reader trims backlogs anyway)
    }
    unsafe { p.add(w % RING).write(s) };
    WR.store(w.wrapping_add(1), Ordering::Release);
}

fn pop() -> Option<i16> {
    let p = BUF.load(Ordering::Relaxed);
    let r = RD.load(Ordering::Relaxed);
    if p.is_null() || WR.load(Ordering::Acquire) == r {
        return None;
    }
    let s = unsafe { p.add(r % RING).read() };
    RD.store(r.wrapping_add(1), Ordering::Release);
    Some(s)
}

/// A source other than the player empties the ring (not while it plays:
/// that would cut the music).
fn flush() {
    if !MEDIA.load(Ordering::Relaxed) {
        flush_raw();
    }
}

fn flush_raw() {
    RD.store(WR.load(Ordering::Acquire), Ordering::Release);
}

// ---------------------------------------------------------------- output

/// The page's mode table (v2 `MODES`); `iq` has no audio here.
const MODE_NAMES: [&str; 8] = ["lsb", "usb", "am", "sam", "nfm", "fm", "cwl", "cwu"];

/// Play the ring on the DAC, forever.
pub async fn play(
    i2s1: I2S1<'static>,
    dma: DMA_CH1<'static>,
    bck: GPIO3<'static>,
    ws: GPIO45<'static>,
    dout: GPIO42<'static>,
    mute: GPIO46<'static>,
) -> ! {
    let mut mute = Output::new(mute, Level::Low, OutputConfig::default());
    let cfg = TdmConfig::new_tdm_philips()
        .with_sample_rate(Rate::from_hz(OUT_RATE))
        .with_data_format(DataFormat::Data32Channel32)
        .with_channels(Channels::STEREO);
    let i2s = match I2s::new(i2s1, dma, cfg) {
        Ok(i) => i.into_async(),
        Err(e) => {
            log::warn!("audio: I2S: {e:?}");
            loop {
                Timer::after(Duration::from_secs(3600)).await;
            }
        }
    };
    let mut tx = i2s.i2s_tx.with_bclk(bck).with_ws(ws).with_dout(dout).build();
    // 4 x 3072 B = 1536 stereo frames = 64 ms queued in the DMA (internal
    // RAM); one wake-up per 16 ms.
    let mut buf = dma_tx_stream_buffer!(12288, 3072);
    let mut o = Out::default();
    loop {
        // Nothing runs while there is no session: an always-running I2S
        // (250 wake-ups a second) cost the Bluetooth link ~40 % of its
        // writes even with no audio (2026-11-25).
        mute.set_level(Level::Low);
        while !LIVE.load(Ordering::Relaxed) && EXT.load(Ordering::Relaxed) == 0 && !MEDIA.load(Ordering::Relaxed) {
            Timer::after(Duration::from_millis(50)).await;
        }
        let mut tr = match tx.write(buf) {
            Ok(t) => t,
            Err((e, t, b)) => {
                log::warn!("audio: DMA start: {e:?}");
                tx = t;
                buf = b;
                Timer::after(Duration::from_secs(1)).await;
                continue;
            }
        };
        // Bytes of silence pushed since the session ended: the DMA buffer
        // must be all silence before it stops, as it starts with whatever
        // it held.
        let mut quiet = 0usize;
        loop {
            while tr.available_bytes() >= 8 {
                tr.push_with(|b| {
                    let n = b.len() / 8 * 8;
                    o.fill(&mut b[..n]);
                    n
                });
            }
            mute.set_level(if o.audible { Level::High } else { Level::Low });
            if !LIVE.load(Ordering::Relaxed) && EXT.load(Ordering::Relaxed) == 0 && !MEDIA.load(Ordering::Relaxed) && o.gain == 0 {
                quiet += 1;
                if quiet > 6 {
                    break;
                }
            } else {
                quiet = 0;
            }
            if tr.wait_for_available_async().await.is_err() {
                // We were late and the DMA ran dry: start it again.
                log::warn!("audio: DMA underrun, restarting");
                break;
            }
        }
        let (t, b) = tr.stop();
        tx = t;
        buf = b;
    }
}

/// Resampler, jitter buffer and volume.
struct Out {
    /// Fraction between `prev` and `cur`, Q16.
    phase: u32,
    prev: i32,
    cur: i32,
    buffering: bool,
    /// Gain Q15, ramped towards the page's volume.
    gain: i32,
    audible: bool,
    underruns: u32,
    at: Instant,
    want: i32,
    vol_at: Instant,
}

impl Default for Out {
    fn default() -> Self {
        Self { phase: 0, prev: 0, cur: 0, buffering: true, gain: 0, audible: false, underruns: 0, at: Instant::now(), want: 0, vol_at: Instant::now() }
    }
}

impl Out {
    fn fill(&mut self, b: &mut [u8]) {
        let rate = RATE.load(Ordering::Relaxed).clamp(8_000, 48_000);
        let ms = |m: u32| (rate * m / 1000) as usize;
        let ext = EXT.load(Ordering::Relaxed) as i32;
        let media = MEDIA.load(Ordering::Relaxed);
        let live = media || LIVE.load(Ordering::Relaxed) || ext != 0;
        // 300 ms in hand rides over Wi-Fi gaps; audio that arrives in
        // bursts needs a burst and a bit. Above `ahead` it plays 1 %
        // faster, above `jump` (a stall delivered a backlog) it drops back.
        // (The player reads a local card: no arrival gaps to cover.)
        let j = if media { 0 } else { JITTER_MS.load(Ordering::Relaxed).min(2_500) };
        let cap = (RING as u32 * 1000 / rate).saturating_sub(300);
        let t = (j + j / 4 + 150).max(300).min(cap * 6 / 10);
        let a = (t + j.max(200)).min(cap * 8 / 10);
        let (target, ahead, jump) = (ms(t), ms(a), ms((a + 600).min(cap)));

        if !live {
            self.buffering = true;
        }
        let lvl = level();
        if self.buffering && live && lvl >= target {
            self.buffering = false;
        }
        if !self.buffering && lvl > jump {
            // A long stall delivered a burst: back to the target at once.
            for _ in 0..lvl - target {
                let _ = pop();
            }
        }
        let mut step = (rate as u64 * 65536 / OUT_RATE as u64) as u32;
        if !self.buffering && lvl > ahead {
            step += step / 100; // a little behind: play 1 % faster
        }

        // The page's volume, looked up every ~50 ms.
        if self.vol_at.elapsed() >= Duration::from_millis(50) {
            self.vol_at = Instant::now();
            let st = uber::state();
            // Another source plays at its own fixed volume.
            let vol = if media { MEDIA_VOL.load(Ordering::Relaxed) as i32 } else if ext != 0 { ext } else if st.muted { 0 } else { st.volume.min(100) as i32 };
            self.want = vol.pow(2) * 32768 / 10_000;
        }
        let want = if live { self.want } else { 0 };
        self.audible = live && !self.buffering;

        for f in b.chunks_exact_mut(8) {
            let mut s = 0i32;
            if !self.buffering {
                self.phase += step;
                while self.phase >= 65536 {
                    self.phase -= 65536;
                    self.prev = self.cur;
                    match pop() {
                        Some(v) => self.cur = v as i32,
                        None => {
                            self.buffering = true;
                            self.underruns += 1;
                            if live {
                                DRY_AT.store((Instant::now().as_secs() as u32).max(1), Ordering::Relaxed);
                            }
                            self.cur = 0;
                            break;
                        }
                    }
                }
                s = self.prev + (((self.cur - self.prev) * (self.phase as i32 >> 1)) >> 15);
            }
            self.gain += (want - self.gain) >> 9;
            let v = ((s * self.gain) >> 15).clamp(-32768, 32767) << 16;
            let le = v.to_le_bytes();
            f[..4].copy_from_slice(&le);
            f[4..].copy_from_slice(&le);
        }

        if self.at.elapsed() >= Duration::from_secs(10) {
            self.at = Instant::now();
            if live || self.underruns > 0 {
                log::info!("audio: buffer {} ms (target {t}, arrival gaps up to {j}), {} underruns in 10 s", lvl as u32 * 1000 / rate, self.underruns);
            }
            self.underruns = 0;
        }
    }
}

// ---------------------------------------------------------------- network

#[derive(Debug)]
enum End {
    Closed,
    Refused,
    Silent,
    PageGone,
    /// Lookup, connect, TLS handshake or I/O (`net.rs`).
    #[allow(dead_code)]
    Net(NetErr),
}

impl From<NetErr> for End {
    fn from(e: NetErr) -> Self {
        End::Net(e)
    }
}


/// What the audio session should be tuned to: (Hz, mode, low, high).
type Tune = (u32, &'static str, i32, i32);

fn wanted() -> Option<Tune> {
    // Only while the dial shows UberSDR: switched to the Flex, it's silent.
    if !crate::radio::USE_UBER.load(Ordering::Relaxed) || crate::mic::TESTING.load(Ordering::Relaxed) || crate::radio::released() {
        return None;
    }
    // The receiver list is being fetched, or another receiver was chosen.
    if crate::radio::instances::hold() {
        return None;
    }
    // An OpenWebRX receiver: its own session carries the audio.
    if Server::current().owrx {
        return None;
    }
    let s = uber::state();
    if !s.connected || !s.valid || s.freq == 0 {
        return None;
    }
    let mode = *MODE_NAMES.get(s.mode as usize)?;
    Some((s.freq, mode, s.bw_lo, s.bw_hi))
}

/// The session the audio link is in now (empty = none): registered, its
/// WebSocket open. The spectrum link joins the SAME session, as the web
/// page does. With a session of its own the server (reached through the
/// tunnel, i.e. not from the LAN) closed the spectrum link after 60 s,
/// every time; in the audio's session it stays (both checked from the Mac,
/// 2026-11-26). A session id cannot be reused once its session has ended
/// (`410 Gone`): each audio connection makes a new one.
static SESSION: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<String<36>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(String::new()));

fn set_session(sid: &str) {
    SESSION.lock(|s| {
        let mut s = s.borrow_mut();
        s.clear();
        let _ = s.push_str(sid);
    });
}

/// The server the audio session is on (the spectrum link joins it there).
static SERVER: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<Option<Server>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(None));

fn set_server(srv: &Server) {
    SERVER.lock(|s| *s.borrow_mut() = Some(srv.clone()));
}

/// The server of the audio session ([`current_session`]).
pub fn session_server() -> Option<Server> {
    SERVER.lock(|s| s.borrow().clone())
}

/// The audio link's session id, while it has one.
pub fn current_session() -> Option<String<36>> {
    SESSION.lock(|s| {
        let s = s.borrow();
        (!s.is_empty()).then(|| s.clone())
    })
}

fn new_session_id() -> String<36> {
    let rng = esp_hal::rng::Rng::new();
    let mut b = [0u8; 16];
    for c in b.chunks_mut(4) {
        c.copy_from_slice(&rng.random().to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let mut s = String::new();
    for (i, x) in b.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            let _ = s.push('-');
        }
        let _ = write!(s, "{x:02x}");
    }
    s
}

/// Keep an audio session going while the UberSDR page is connected.
pub async fn run(stack: Stack<'static>, mem: &'static mut AudioMem) -> ! {
    BUF.store(mem.ring.as_mut_ptr(), Ordering::Release);
    let AudioMem { rx, tx, frame, pcm, tls, .. } = mem;
    let mut dec = ruzstd::decoding::FrameDecoder::new();
    let mut pause = 2u64;
    loop {
        while wanted().is_none() {
            Timer::after(Duration::from_millis(300)).await;
        }
        stack.wait_config_up().await;
        let sid = new_session_id();
        // The server as the setup page has it now (the LAN for the shack's
        // tunnel when at home).
        crate::net::check_home(stack).await;
        let srv = Server::current();
        set_server(&srv);
        UBER_BUSY.store(true, Ordering::Relaxed);
        let r = async {
            register(stack, &srv, &sid, rx, tx, tls).await?;
            let mut sock = Conn::open(stack, &srv, &mut rx[..], &mut tx[..], tls).await?;
            let r = session(&mut sock, &srv, &sid, &mut dec, frame, pcm).await;
            set_session("");
            // Say goodbye (a WebSocket close), so the server ends the
            // session's stream now and not at its own time-out.
            let _ = embassy_time::with_timeout(Duration::from_millis(300), send(&mut sock, 0x8, &[])).await;
            sock.close().await;
            r
        }
        .await;
        LIVE.store(false, Ordering::Relaxed);
        UBER_BUSY.store(false, Ordering::Relaxed);
        match r {
            Err(End::PageGone) => {
                log::info!("audio: page gone or dial on the radio, session closed");
                pause = 2;
            }
            r => {
                log::warn!("audio: session ended: {r:?}");
                Timer::after(Duration::from_secs(pause)).await;
                pause = (pause * 2).min(30);
            }
        }
    }
}

/// `POST /connection`: registers the session id; the server says if we may listen.
async fn register(
    stack: Stack<'static>,
    srv: &Server,
    sid: &str,
    rx: &mut [u8],
    tx: &mut [u8],
    tls: &mut TlsMem,
) -> Result<(), End> {
    let mut sock = Conn::open(stack, srv, rx, tx, tls).await?;
    let host = srv.host_header();
    let mut body: String<80> = String::new();
    let _ = write!(body, "{{\"user_session_id\":\"{sid}\"}}");
    let mut req: String<256> = String::new();
    let _ = write!(
        req,
        "POST /connection HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {UA}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(req.as_bytes()).await?;
    let mut got = [0u8; 768];
    let mut n = 0;
    while n < got.len() {
        match sock.read(&mut got[n..]).await {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    sock.abort();
    let text = core::str::from_utf8(&got[..n]).unwrap_or("");
    if text.starts_with("HTTP/1.1 200") && text.contains("\"allowed\":true") {
        Ok(())
    } else {
        log::warn!("audio: /connection: {}", text.get(..120.min(text.len())).unwrap_or("?"));
        Err(End::Refused)
    }
}

async fn session(
    sock: &mut Conn<'_>,
    srv: &Server,
    sid: &str,
    dec: &mut ruzstd::decoding::FrameDecoder,
    frame: &mut [u8],
    pcm: &mut [u8],
) -> Result<(), End> {
    let Some(mut tuned) = wanted() else { return Err(End::PageGone) };
    let host = srv.host_header();
    let mut req: String<480> = String::new();
    let _ = write!(
        req,
        "GET /ws?frequency={}&mode={}&bandwidthLow={}&bandwidthHigh={}&user_session_id={sid}&format=pcm-zstd&version=3 HTTP/1.1\r\n\
         Host: {host}\r\nUser-Agent: {UA}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a25vYi1kaWFsLXZ1MmNwbA==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        tuned.0, tuned.1, tuned.2, tuned.3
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
        log::warn!("audio: upgrade refused: {:?}", core::str::from_utf8(&head).unwrap_or("?"));
        return Err(End::Refused);
    }
    log::info!("audio: streaming {} Hz {}", tuned.0, tuned.1);
    flush();
    SNR.store(f32::NAN.to_bits(), Ordering::Relaxed);
    DBFS.store(f32::NAN.to_bits(), Ordering::Relaxed);
    set_session(sid);
    JITTER_MS.store(0, Ordering::Relaxed);
    let (mut jit_now, mut jit_prev, mut jit_at) = (0u32, 0u32, Instant::now());
    LIVE.store(true, Ordering::Relaxed);
    // A new session starts ungated.
    SQUELCH_SENT.store(SQUELCH.load(Ordering::Relaxed) == -999, Ordering::Relaxed);

    let started = Instant::now();
    let mut last_audio = Instant::now();
    let mut last_tune = Instant::now();
    let mut last_ping = Instant::now();
    let (mut frames, mut bad, mut stat_at) = (0u32, 0u32, Instant::now());
    loop {
        let mut first = [0u8; 1];
        match select(sock.read(&mut first), Timer::after(Duration::from_millis(100))).await {
            Either::First(r) => {
                if r? == 0 {
                    log::warn!("audio: server closed the socket after {} ms, {frames} frames", started.elapsed().as_millis());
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
                // Read it all; keep what fits.
                let keep = len.min(frame.len());
                sock.read_exact(&mut frame[..keep]).await?;
                let mut left = len - keep;
                while left > 0 {
                    let mut skip = [0u8; 64];
                    let n = left.min(skip.len());
                    sock.read_exact(&mut skip[..n]).await?;
                    left -= n;
                }
                match opcode {
                    0x2 if keep == len => {
                        if on_audio(dec, &frame[..len], pcm) {
                            // How unevenly it arrives (not the first frame:
                            // its wait is the connection's). The player
                            // gets the worst of this 10 s and the last.
                            if frames > 0 {
                                jit_now = jit_now.max(last_audio.elapsed().as_millis() as u32);
                            }
                            if jit_at.elapsed() >= Duration::from_secs(10) {
                                JITTER_MS.store(jit_now.max(jit_prev), Ordering::Relaxed);
                                (jit_prev, jit_now, jit_at) = (jit_now, 0, Instant::now());
                            } else if jit_now > JITTER_MS.load(Ordering::Relaxed) {
                                JITTER_MS.store(jit_now, Ordering::Relaxed);
                            }
                            frames += 1;
                            last_audio = Instant::now();
                        } else {
                            bad += 1;
                        }
                    }
                    0x8 => {
                        log::warn!(
                            "audio: close frame after {} ms, {frames} frames: {:?}",
                            started.elapsed().as_millis(),
                            core::str::from_utf8(&frame[2.min(keep)..keep]).unwrap_or("?")
                        );
                        return Err(End::Closed);
                    }
                    // Status and pong messages are routine; errors are worth a line.
                    0x1 if frame[..keep].windows(ERR.len()).any(|w| w == ERR) => {
                        log::warn!("audio: {:?}", core::str::from_utf8(&frame[..keep.min(160)]).unwrap_or("?"))
                    }
                    0x9 => send(sock, 0xA, &frame[..keep.min(125)]).await?,
                    _ => {}
                }
            }
            Either::Second(()) => {}
        }

        let Some(want) = wanted() else {
            let _ = send(sock, 0x8, &[]).await;
            return Err(End::PageGone);
        };
        if want != tuned && last_tune.elapsed() >= Duration::from_millis(100) {
            let mut m: String<160> = String::new();
            let _ = write!(
                m,
                "{{\"type\":\"tune\",\"frequency\":{},\"mode\":\"{}\",\"bandwidthLow\":{},\"bandwidthHigh\":{}}}",
                want.0, want.1, want.2, want.3
            );
            send(sock, 0x1, m.as_bytes()).await?;
            tuned = want;
            last_tune = Instant::now();
        }
        if !SQUELCH_SENT.swap(true, Ordering::Relaxed) {
            let mut m: String<64> = String::new();
            let _ = write!(m, "{{\"type\":\"set_audio_gate\",\"min_snr\":{}}}", SQUELCH.load(Ordering::Relaxed));
            send(sock, 0x1, m.as_bytes()).await?;
        }
        if last_ping.elapsed() >= Duration::from_secs(20) {
            send(sock, 0x1, b"{\"type\":\"ping\"}").await?;
            last_ping = Instant::now();
        }
        // A closed squelch gate may stop the frames: allow a long quiet then.
        let quiet = if SQUELCH.load(Ordering::Relaxed) == -999 { 3 } else { 60 };
        if last_audio.elapsed() >= Duration::from_secs(quiet) {
            return Err(End::Silent);
        }
        if stat_at.elapsed() >= Duration::from_secs(10) {
            if bad > 0 {
                log::warn!("audio: {frames} frames, {bad} bad in 10 s");
            }
            frames = 0;
            bad = 0;
            stat_at = Instant::now();
        }
    }
}

/// Decode one frame into the ring. False if it wasn't audio we understand.
fn on_audio(dec: &mut ruzstd::decoding::FrameDecoder, z: &[u8], pcm: &mut [u8]) -> bool {
    let n = match dec.decode_all(z, pcm) {
        Ok(n) => n,
        Err(_) => return false,
    };
    let p = &pcm[..n];
    if p.len() < 13 {
        return false;
    }
    let (hl, ch) = match u16::from_le_bytes([p[0], p[1]]) {
        20547 => {
            let hl = if p[2] >= 2 { 37 } else { 29 };
            if p.len() < hl {
                return false;
            }
            if hl == 37 {
                let f = |a: usize| f32::from_le_bytes([p[a], p[a + 1], p[a + 2], p[a + 3]]);
                let (pw, nz) = (f(25), f(29));
                let snr = if pw > -900.0 && nz > -900.0 { pw - nz } else { f32::NAN };
                SNR.store(snr.to_bits(), Ordering::Relaxed);
                DBFS.store(if pw > -900.0 { pw } else { f32::NAN }.to_bits(), Ordering::Relaxed);
            }
            let rate = u32::from_le_bytes([p[20], p[21], p[22], p[23]]);
            if rate != 0 {
                RATE.store(rate, Ordering::Relaxed);
            }
            (hl, p[24].max(1) as usize)
        }
        20557 => (13, 1),
        _ => return false,
    };
    for s in p[hl..].chunks_exact(2 * ch) {
        push(i16::from_be_bytes([s[0], s[1]]));
    }
    true
}

/// Send one masked frame (clients must mask; payloads here are short).
async fn send(sock: &mut Conn<'_>, opcode: u8, data: &[u8]) -> Result<(), End> {
    let mask = (Instant::now().as_ticks() as u32).wrapping_mul(2_654_435_761).to_le_bytes();
    let mut out: heapless::Vec<u8, 200> = heapless::Vec::new();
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
