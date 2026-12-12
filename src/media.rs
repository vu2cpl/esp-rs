//! The music player: MP3 and WAV files from the microSD card on the dial's
//! speaker (menu -> Music player).
//!
//! - Card: SPI mode on SPI3 (CLK GPIO39, CMD/MOSI GPIO38, D0/MISO GPIO40,
//!   D3/CS GPIO47; D1 and D2 are held up). The board wires the slot for
//!   4-bit SDMMC, but esp-hal has no SDMMC host driver, and SPI mode at
//!   20 MHz reads ~2 MB/s, fifty times what a 320 kbit/s MP3 needs.
//!   `embedded-sdmmc` reads FAT16 / FAT32 (not exFAT) with long names.
//! - Files: the `MUSIC` folder if the card has one, else the top folder;
//!   `.mp3` and `.wav` (16-bit PCM), sorted by name. macOS's `._` files and
//!   hidden files are left out. The list is read when the player opens.
//! - Decode: minimp3 in C (`third_party/minimp3`: the pure-Rust port trips
//!   an Xtensa LLVM bug) into i16, mixed to
//!   mono (the speaker is mono), a 10 kHz low-pass (the output runs at
//!   24 kHz, `audio::OUT_RATE`), then into the speaker's ring
//!   (`audio::media_*`), ~450 ms ahead. While music plays it has the
//!   speaker; pause or stop it and the radio is heard again. Push-to-talk
//!   pauses it.
//! - Everything big (decoder state, buffers, the list) is in PSRAM
//!   ([`MediaMem`]); the card is only touched from this task, on core 0.

use core::cell::RefCell;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicI32, AtomicU8, AtomicU32, Ordering};

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
};
use embassy_time::{Duration, Instant, Timer};
use embedded_hal_bus::spi::ExclusiveDevice;
use embedded_sdmmc::{
    LfnBuffer, Mode, RawDirectory, RawFile, RawVolume, SdCard, ShortFileName, TimeSource, Timestamp, VolumeIdx, VolumeManager,
    sdcard::spi::AcquireOpts,
};
use esp_hal::{
    Blocking,
    delay::Delay,
    gpio::Output,
    spi::master::{Config as SpiConfig, Spi},
    time::Rate,
};
use heapless::{String, Vec};

use crate::audio;

/// The most files the list holds.
pub const MAX_TRACKS: usize = 256;
/// A track's name, as shown (the long name, cut to fit).
pub const NAME: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Mp3,
    Wav,
}

#[derive(Clone)]
pub struct Track {
    pub name: String<NAME>,
    short: ShortFileName,
    kind: Kind,
}

pub type TrackList = Vec<Track, MAX_TRACKS>;

// ---------------------------------------------------------------- minimp3

/// Samples one frame can give (both channels).
const MAX_SAMPLES: usize = 1152 * 2;

/// minimp3's `mp3dec_t` (plain arrays; its size is checked against C's).
#[repr(C)]
struct Mp3Dec {
    mdct_overlap: [[f32; 288]; 2],
    qmf_state: [f32; 960],
    reserv: i32,
    free_format_bytes: i32,
    header: [u8; 4],
    reserv_buf: [u8; 511],
}

/// minimp3's `mp3dec_frame_info_t`.
#[repr(C)]
#[derive(Default)]
struct FrameInfo {
    frame_bytes: i32,
    frame_offset: i32,
    channels: i32,
    hz: i32,
    layer: i32,
    bitrate_kbps: i32,
}

/// Room for minimp3's `mp3dec_scratch_t` (checked against C's size).
const SCRATCH: usize = 20 * 1024;

#[repr(C, align(8))]
struct Scratch([u8; SCRATCH]);

unsafe extern "C" {
    fn mp3dec_init(dec: *mut Mp3Dec);
    fn mp3dec_decode_frame(dec: *mut Mp3Dec, mp3: *const u8, mp3_bytes: i32, pcm: *mut i16, info: *mut FrameInfo) -> i32;
    fn minimp3_scratch_size() -> usize;
    fn minimp3_dec_size() -> usize;
    static mut minimp3_scratch: *mut u8;
}

/// The player's buffers, in PSRAM (main.rs places them).
pub struct MediaMem {
    dec: Mp3Dec,
    scratch: Scratch,
    inbuf: [u8; IN_BUF],
    pcm: [i16; MAX_SAMPLES],
    lfn: [u8; 256],
    /// The list being read (swapped with [`TRACKS`]'s when done).
    scan: TrackList,
}

impl MediaMem {
    /// The value to write in place (it is ~60 KB: never build one on a stack).
    pub const NEW: MediaMem = MediaMem {
        dec: Mp3Dec { mdct_overlap: [[0.0; 288]; 2], qmf_state: [0.0; 960], reserv: 0, free_format_bytes: 0, header: [0; 4], reserv_buf: [0; 511] },
        scratch: Scratch([0; SCRATCH]),
        inbuf: [0; IN_BUF],
        pcm: [0; MAX_SAMPLES],
        lfn: [0; 256],
        scan: Vec::new(),
    };
}

/// MP3 input: several frames, as the decoder wants (it only trusts a frame
/// once it sees the next).
const IN_BUF: usize = 16 * 1024;
/// Read from the card this much at a time (~2 ms of blocking SPI).
const READ: usize = 4096;

// ---------------------------------------------------------------- shared

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum State {
    /// Not looked at the card yet.
    Idle = 0,
    Scanning = 1,
    NoCard = 2,
    /// A card, but no music on it.
    Empty = 3,
    Stopped = 4,
    Playing = 5,
    Paused = 6,
}

impl State {
    fn from(v: u8) -> Self {
        match v {
            1 => State::Scanning,
            2 => State::NoCard,
            3 => State::Empty,
            4 => State::Stopped,
            5 => State::Playing,
            6 => State::Paused,
            _ => State::Idle,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    /// Read the card's list again (stops what plays).
    Scan,
    Play(usize),
    /// Play / pause.
    Toggle,
    Next,
    Prev,
    Stop,
}

static CMDS: Channel<CriticalSectionRawMutex, Cmd, 4> = Channel::new();
static STATE: AtomicU8 = AtomicU8::new(State::Idle as u8);
/// The track playing or last played (-1 = none).
static CUR: AtomicI32 = AtomicI32::new(-1);
static POS_MS: AtomicU32 = AtomicU32::new(0);
/// The track's length, ms (0 = not known; for an MP3 it assumes a constant
/// bitrate).
static LEN_MS: AtomicU32 = AtomicU32::new(0);
/// Changes whenever anything above does (the screen redraws on a change).
static VERSION: AtomicU32 = AtomicU32::new(0);
/// The list the screen shows (the task reads into its own, then swaps).
static TRACKS: Mutex<CriticalSectionRawMutex, RefCell<Option<&'static mut TrackList>>> = Mutex::new(RefCell::new(None));
/// Why the last thing failed, in short words ("" = nothing).
static NOTE: Mutex<CriticalSectionRawMutex, RefCell<String<40>>> = Mutex::new(RefCell::new(String::new()));

pub fn send(c: Cmd) {
    if CMDS.try_send(c).is_err() {
        log::warn!("media: command queue full, {c:?} dropped");
    }
}

pub fn state() -> State {
    State::from(STATE.load(Ordering::Relaxed))
}

pub fn current() -> Option<usize> {
    usize::try_from(CUR.load(Ordering::Relaxed)).ok()
}

/// (elapsed, length) in ms; length 0 = not known.
pub fn position() -> (u32, u32) {
    (POS_MS.load(Ordering::Relaxed), LEN_MS.load(Ordering::Relaxed))
}

pub fn version() -> u32 {
    VERSION.load(Ordering::Relaxed)
}

pub fn count() -> usize {
    TRACKS.lock(|t| t.borrow().as_ref().map_or(0, |l| l.len()))
}

pub fn name(i: usize) -> Option<String<NAME>> {
    TRACKS.lock(|t| t.borrow().as_ref().and_then(|l| l.get(i)).map(|t| t.name.clone()))
}

pub fn note() -> String<40> {
    NOTE.lock(|n| n.borrow().clone())
}

pub fn volume() -> u32 {
    audio::media_vol()
}

pub fn set_volume(pct: u32) {
    audio::media_volume(pct);
    bump();
}

fn bump() {
    VERSION.fetch_add(1, Ordering::Relaxed);
    crate::radio::CHANGED.signal(());
}

fn set_state(s: State) {
    if STATE.swap(s as u8, Ordering::Relaxed) != s as u8 {
        log::info!("media: {s:?}");
    }
    bump();
}

fn set_note(s: &str) {
    NOTE.lock(|n| {
        let mut n = n.borrow_mut();
        n.clear();
        for c in s.chars() {
            if n.push(c).is_err() {
                break;
            }
        }
    });
    if !s.is_empty() {
        log::warn!("media: {s}");
    }
    bump();
}

// ---------------------------------------------------------------- card

struct NoClock;

impl TimeSource for NoClock {
    fn get_timestamp(&self) -> Timestamp {
        // Read only: the time is never written anywhere.
        Timestamp { year_since_1970: 56, zero_indexed_month: 0, zero_indexed_day: 0, hours: 0, minutes: 0, seconds: 0 }
    }
}

type Dev = ExclusiveDevice<Spi<'static, Blocking>, Output<'static>, Delay>;
type Card = SdCard<Dev, Delay>;
type Vm = VolumeManager<Card, NoClock>;

/// The card driver (its block cache and open-file tables, ~2.5 KB), in
/// PSRAM: in the task's state it came off core 0's stack. main.rs places
/// it; [`run`] fills it.
pub struct CardMem(core::mem::MaybeUninit<Vm>);

impl CardMem {
    pub const NEW: CardMem = CardMem(core::mem::MaybeUninit::uninit());
}

/// What is open on the card: the volume, the music folder and its parent.
struct Open {
    vol: RawVolume,
    root: RawDirectory,
    dir: Option<RawDirectory>,
}

impl Open {
    fn dir(&self) -> RawDirectory {
        self.dir.unwrap_or(self.root)
    }
}

fn clock(vm: &Vm, hz: u32) {
    vm.device(|card| {
        card.spi(|dev| {
            if let Err(e) = dev.bus_mut().apply_config(&SpiConfig::default().with_frequency(Rate::from_hz(hz))) {
                log::warn!("media: SPI clock {hz}: {e:?}");
            }
        })
    });
}

fn close_all(vm: &Vm, open: &mut Option<Open>, file: &mut Option<RawFile>) {
    if let Some(f) = file.take() {
        let _ = vm.close_file(f);
    }
    if let Some(o) = open.take() {
        if let Some(d) = o.dir {
            let _ = vm.close_dir(d);
        }
        let _ = vm.close_dir(o.root);
        let _ = vm.close_volume(o.vol);
    }
}

fn wanted(name: &str, short: &ShortFileName) -> Option<Kind> {
    if name.starts_with('.') {
        return None; // macOS's ._ files, .Trashes and the like
    }
    match short.extension() {
        b"MP3" => Some(Kind::Mp3),
        b"WAV" => Some(Kind::Wav),
        _ => None,
    }
}

/// Look at the card and read its list into `list`. None = no usable card
/// (the note says why).
fn scan(vm: &Vm, lfn: &mut [u8], list: &mut TrackList) -> Option<Open> {
    list.clear();
    // From the start, slowly (a card may have been swapped).
    vm.device(|card| card.mark_card_uninit());
    clock(vm, 400_000);
    let bytes = match vm.device(|card| card.num_bytes()) {
        Ok(b) => b,
        Err(e) => {
            log::info!("media: no card: {e:?}");
            set_note("no card");
            return None;
        }
    };
    clock(vm, 20_000_000);
    log::info!("media: card {} MB", bytes / 1_000_000);
    let vol = match vm.open_raw_volume(VolumeIdx(0)) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("media: volume: {e:?}");
            set_note("card not FAT32");
            return None;
        }
    };
    let root = match vm.open_root_dir(vol) {
        Ok(d) => d,
        Err(e) => {
            log::warn!("media: root: {e:?}");
            let _ = vm.close_volume(vol);
            set_note("card unreadable");
            return None;
        }
    };
    let dir = vm.open_dir(root, "MUSIC").ok();
    let open = Open { vol, root, dir };
    let mut lb = LfnBuffer::new(lfn);
    let r = vm.iterate_dir_lfn(open.dir(), &mut lb, |e, long| {
        if e.attributes.is_directory() || e.attributes.is_hidden() || e.attributes.is_volume() {
            return core::ops::ControlFlow::Continue(());
        }
        let mut name: String<NAME> = String::new();
        match long {
            Some(l) => {
                for c in l.chars() {
                    if name.push(c).is_err() {
                        break;
                    }
                }
            }
            None => {
                let _ = write!(name, "{}", e.name);
            }
        }
        if let Some(kind) = wanted(&name, &e.name) {
            if list.push(Track { name, short: e.name.clone(), kind }).is_err() {
                return core::ops::ControlFlow::Break(());
            }
        }
        core::ops::ControlFlow::Continue(())
    });
    if let Err(e) = r {
        log::warn!("media: list: {e:?}");
    }
    // By name, ignoring case (insertion sort: a few hundred at most).
    fn key(t: &Track) -> impl Iterator<Item = u8> + '_ {
        t.name.bytes().map(|b| b.to_ascii_lowercase())
    }
    for i in 1..list.len() {
        let mut j = i;
        while j > 0 && key(&list[j - 1]).gt(key(&list[j])) {
            list.swap(j - 1, j);
            j -= 1;
        }
    }
    log::info!("media: {} tracks in {}", list.len(), if open.dir.is_some() { "MUSIC" } else { "the top folder" });
    Some(open)
}

// ---------------------------------------------------------------- decode

/// A second-order Butterworth low-pass (transposed direct form II).
struct LowPass {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl LowPass {
    fn new(rate: u32, fc: f32) -> Self {
        let w = 2.0 * core::f32::consts::PI * fc.min(rate as f32 * 0.45) / rate as f32;
        let (s, c) = (libm::sinf(w), libm::cosf(w));
        let alpha = s / (2.0 * core::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - c) / a0;
        Self { b0: b1 / 2.0, b1, b2: b1 / 2.0, a1: -2.0 * c / a0, a2: (1.0 - alpha) / a0, z1: 0.0, z2: 0.0 }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// The track being played.
struct Play {
    file: RawFile,
    kind: Kind,
    /// Bytes held in `inbuf[start..end]`.
    start: usize,
    end: usize,
    eof: bool,
    /// The stream's rate and channels (MP3: from the first frame).
    rate: u32,
    chans: usize,
    /// Samples (per channel) decoded so far.
    decoded: u64,
    /// Bytes of audio in the file (for the length).
    audio_bytes: u32,
    lp: Option<LowPass>,
    /// The speaker's ring was started at `rate`.
    started: bool,
}

fn fill(vm: &Vm, mem: &mut MediaMem, p: &mut Play) {
    if p.eof || IN_BUF - p.end < READ && p.start == 0 {
        return;
    }
    if IN_BUF - p.end < READ {
        mem.inbuf.copy_within(p.start..p.end, 0);
        p.end -= p.start;
        p.start = 0;
    }
    match vm.read(p.file, &mut mem.inbuf[p.end..p.end + READ]) {
        Ok(0) => p.eof = true,
        Ok(n) => p.end += n,
        Err(e) => {
            log::warn!("media: read: {e:?}");
            p.eof = true;
        }
    }
}

/// Open track `i`: its header read, the decoder ready.
fn open_track(vm: &Vm, open: &Open, mem: &mut MediaMem, t: &Track) -> Option<Play> {
    let file = match vm.open_file_in_dir(open.dir(), &t.short, Mode::ReadOnly) {
        Ok(f) => f,
        Err(e) => {
            log::warn!("media: open {}: {e:?}", t.name);
            set_note("can't open the file");
            return None;
        }
    };
    let size = vm.file_length(file).unwrap_or(0);
    let mut p = Play {
        file,
        kind: t.kind,
        start: 0,
        end: 0,
        eof: false,
        rate: 0,
        chans: 2,
        decoded: 0,
        audio_bytes: size,
        lp: None,
        started: false,
    };
    fill(vm, mem, &mut p);
    fill(vm, mem, &mut p);
    let bad = |why: &str| {
        let _ = vm.close_file(file);
        set_note(why);
        None
    };
    match t.kind {
        Kind::Mp3 => {
            // SAFETY: our own decoder state, in PSRAM.
            unsafe { mp3dec_init(&mut mem.dec) };
            // An ID3v2 tag (it may hold the cover picture): skip it, so its
            // bytes are never taken for audio.
            let b = &mem.inbuf[..p.end];
            if b.len() >= 10 && &b[..3] == b"ID3" {
                let n = b[6..10].iter().fold(0u32, |a, &x| (a << 7) | (x & 0x7f) as u32);
                let skip = 10 + n + if b[5] & 0x10 != 0 { 10 } else { 0 };
                log::info!("media: ID3 tag, {skip} bytes");
                if vm.file_seek_from_start(file, skip).is_err() {
                    return bad("bad MP3 tag");
                }
                p.start = 0;
                p.end = 0;
                p.audio_bytes = size.saturating_sub(skip);
                fill(vm, mem, &mut p);
                fill(vm, mem, &mut p);
            }
        }
        Kind::Wav => {
            // RIFF/WAVE: "fmt " (PCM, 16-bit), then "data".
            let b = &mem.inbuf[..p.end];
            if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
                return bad("not a WAV file");
            }
            let u16le = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
            let u32le = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
            let mut at = 12;
            let mut fmt = None;
            loop {
                if at + 8 > b.len() {
                    return bad("WAV header too long");
                }
                let (id, len) = (&b[at..at + 4], u32le(at + 4) as usize);
                if id == b"fmt " && at + 24 <= b.len() {
                    fmt = Some((u16le(at + 8), u16le(at + 10), u32le(at + 12), u16le(at + 22)));
                } else if id == b"data" {
                    p.start = at + 8;
                    p.audio_bytes = len as u32;
                    break;
                }
                at += 8 + len + (len & 1);
            }
            let Some((format, chans, rate, bits)) = fmt else { return bad("WAV has no format") };
            if format != 1 || bits != 16 || !(1..=2).contains(&chans) {
                log::warn!("media: WAV format {format}, {chans} ch, {bits} bit");
                return bad("WAV must be 16-bit PCM");
            }
            p.rate = rate;
            p.chans = chans as usize;
            LEN_MS.store((p.audio_bytes as u64 * 1000 / (rate as u64 * chans as u64 * 2)) as u32, Ordering::Relaxed);
        }
    }
    Some(p)
}

/// Decode the next piece into the speaker's ring. False = the track ended.
fn step(vm: &Vm, mem: &mut MediaMem, p: &mut Play) -> bool {
    if p.end - p.start < IN_BUF / 2 {
        fill(vm, mem, p);
    }
    // One frame's worth of samples, per channel.
    let (n, chans, rate) = match p.kind {
        Kind::Mp3 => {
            let mut info = FrameInfo::default();
            let inp = &mem.inbuf[p.start..p.end];
            // SAFETY: our decoder, its scratch set in `run`; `pcm` holds a
            // whole frame (MINIMP3_MAX_SAMPLES_PER_FRAME).
            let n = unsafe { mp3dec_decode_frame(&mut mem.dec, inp.as_ptr(), inp.len() as i32, mem.pcm.as_mut_ptr(), &mut info) };
            let used = info.frame_bytes.max(0) as usize;
            p.start = (p.start + used).min(p.end);
            if n <= 0 {
                // used > 0: junk or a bad frame skipped. used == 0: not a
                // whole frame in hand.
                if used == 0 {
                    if p.eof {
                        return false;
                    }
                    fill(vm, mem, p);
                }
                return true;
            }
            // The length, from the first frame's bitrate (right for a
            // constant bitrate; a VBR file's is a guess).
            if LEN_MS.load(Ordering::Relaxed) == 0 && info.bitrate_kbps > 0 {
                LEN_MS.store((p.audio_bytes as u64 * 8 / info.bitrate_kbps as u64) as u32, Ordering::Relaxed);
            }
            (n as usize, info.channels.clamp(1, 2) as usize, info.hz.max(0) as u32)
        }
        Kind::Wav => {
            let bytes = (p.end - p.start).min(mem.pcm.len() * 2) / (2 * p.chans) * (2 * p.chans);
            if bytes == 0 {
                if p.eof || p.audio_bytes == 0 {
                    return false;
                }
                fill(vm, mem, p);
                return true;
            }
            let bytes = bytes.min(p.audio_bytes as usize);
            for (k, s) in mem.inbuf[p.start..p.start + bytes].chunks_exact(2).enumerate() {
                mem.pcm[k] = i16::from_le_bytes([s[0], s[1]]);
            }
            p.start += bytes;
            p.audio_bytes -= bytes as u32;
            (bytes / (2 * p.chans), p.chans, p.rate)
        }
    };
    if n == 0 || rate == 0 {
        return true;
    }
    if !p.started || rate != p.rate || chans != p.chans {
        p.rate = rate;
        p.chans = chans;
        p.lp = Some(LowPass::new(rate, 10_000.0));
        audio::media_start(rate);
        p.started = true;
    }
    let lp = p.lp.as_mut().unwrap();
    for k in 0..n {
        let x = if chans == 2 { (mem.pcm[2 * k] as f32 + mem.pcm[2 * k + 1] as f32) * 0.5 } else { mem.pcm[k] as f32 };
        let y = lp.run(x);
        audio::media_push(y.clamp(-32768.0, 32767.0) as i16);
    }
    p.decoded += n as u64;
    true
}

// ---------------------------------------------------------------- task

/// The card's SPI bus (at 400 kHz until the card is up) and its CS pin.
pub async fn run(
    spi: Spi<'static, Blocking>,
    cs: Output<'static>,
    mem: &'static mut MediaMem,
    list: &'static mut TrackList,
    card_mem: &'static mut CardMem,
) -> ! {
    // SAFETY: plain size queries; the scratch pointer is set once, before
    // any decode, and only this task decodes.
    unsafe {
        let (sc, dc) = (minimp3_scratch_size(), minimp3_dec_size());
        if sc > SCRATCH || dc != core::mem::size_of::<Mp3Dec>() {
            log::warn!("media: minimp3 sizes {sc} / {dc} don't fit: no player");
            loop {
                Timer::after(Duration::from_secs(3600)).await;
            }
        }
        minimp3_scratch = mem.scratch.0.as_mut_ptr();
    }
    let dev = match ExclusiveDevice::new(spi, cs, Delay::new()) {
        Ok(d) => d,
        Err(_) => loop {
            Timer::after(Duration::from_secs(3600)).await;
        },
    };
    // Few retries: with no card in the slot each one blocks core 0.
    let card = SdCard::new_with_options(dev, Delay::new(), AcquireOpts { use_crc: true, acquire_retries: 5 });
    let vm: &Vm = card_mem.0.write(VolumeManager::new(card, NoClock));
    TRACKS.lock(|t| *t.borrow_mut() = Some(list));

    let mut open: Option<Open> = None;
    let mut play: Option<Play> = None;
    let mut at_pause: u64 = 0;
    let mut shown = Instant::now();

    loop {
        let playing = state() == State::Playing;
        let cmd = if playing { CMDS.try_receive().ok() } else { Some(CMDS.receive().await) };
        if let Some(c) = cmd {
            log::info!("media: {c:?}");
            let n = count();
            let cur = current();
            // What to play next, if anything.
            let mut start: Option<usize> = None;
            match c {
                Cmd::Scan => {
                    audio::media_end();
                    let mut file = play.take().map(|p| p.file);
                    close_all(vm, &mut open, &mut file);
                    set_note("");
                    set_state(State::Scanning);
                    open = scan(vm, &mut mem.lfn, &mut mem.scan);
                    // The new list goes on screen; the old one is reused next time.
                    TRACKS.lock(|t| {
                        if let Some(shown) = t.borrow_mut().as_mut() {
                            core::mem::swap(*shown, &mut mem.scan);
                        }
                    });
                    CUR.store(-1, Ordering::Relaxed);
                    POS_MS.store(0, Ordering::Relaxed);
                    LEN_MS.store(0, Ordering::Relaxed);
                    set_state(match (&open, count()) {
                        (None, _) => State::NoCard,
                        (Some(_), 0) => State::Empty,
                        _ => State::Stopped,
                    });
                }
                Cmd::Play(i) => start = Some(i),
                Cmd::Toggle => match state() {
                    State::Playing => {
                        // What was queued is dropped: count it as not played.
                        if let Some(p) = &mut play {
                            at_pause = p.decoded.saturating_sub(audio::media_queued() as u64);
                            p.started = false;
                        }
                        audio::media_end();
                        set_state(State::Paused);
                    }
                    State::Paused if play.is_some() => {
                        if let Some(p) = &mut play {
                            p.decoded = at_pause;
                        }
                        set_state(State::Playing);
                    }
                    State::Stopped | State::Paused => start = Some(cur.unwrap_or(0)),
                    _ => {}
                },
                Cmd::Next if n > 0 => start = Some(cur.map_or(0, |c| (c + 1) % n)),
                Cmd::Prev if n > 0 => {
                    // Back to the start of this one, unless it just began.
                    let early = POS_MS.load(Ordering::Relaxed) < 3_000;
                    start = Some(match cur {
                        Some(c) if early => (c + n - 1) % n,
                        Some(c) => c,
                        None => 0,
                    });
                }
                Cmd::Stop => {
                    audio::media_end();
                    if let Some(p) = play.take() {
                        let _ = vm.close_file(p.file);
                    }
                    POS_MS.store(0, Ordering::Relaxed);
                    if open.is_some() {
                        set_state(State::Stopped);
                    }
                }
                _ => {}
            }
            if let (Some(i), Some(o)) = (start, open.as_ref()) {
                audio::media_end();
                if let Some(p) = play.take() {
                    let _ = vm.close_file(p.file);
                }
                let t = TRACKS.lock(|t| t.borrow().as_ref().and_then(|l| l.get(i)).cloned());
                if let Some(t) = t {
                    log::info!("media: playing {} ({:?})", t.name, t.kind);
                    CUR.store(i as i32, Ordering::Relaxed);
                    POS_MS.store(0, Ordering::Relaxed);
                    LEN_MS.store(0, Ordering::Relaxed);
                    set_note("");
                    play = open_track(vm, o, mem, &t);
                    set_state(if play.is_some() { State::Playing } else { State::Stopped });
                }
            }
            continue;
        }

        // Playing: keep the ring ~450 ms ahead.
        let Some(p) = play.as_mut() else {
            set_state(State::Stopped);
            continue;
        };
        // Our own transmission: the mic must not hear the music.
        if crate::radio::flex::PTT.load(Ordering::Relaxed) {
            send(Cmd::Toggle);
            continue;
        }
        if !audio::media_room(MAX_SAMPLES / 2) {
            Timer::after(Duration::from_millis(15)).await;
        } else if !step(vm, mem, p) {
            // The end: the next track, or stop after the last.
            let next = current().map_or(0, |c| c + 1);
            if next < count() {
                send(Cmd::Play(next));
            } else {
                // Let the last ~half second play out.
                while audio::media_queued() > 0 {
                    Timer::after(Duration::from_millis(50)).await;
                }
                send(Cmd::Stop);
            }
            continue;
        } else {
            embassy_futures::yield_now().await;
        }
        if shown.elapsed() >= Duration::from_millis(250) {
            shown = Instant::now();
            if p.rate > 0 {
                let played = p.decoded.saturating_sub(audio::media_queued() as u64);
                POS_MS.store((played * 1000 / p.rate as u64) as u32, Ordering::Relaxed);
                bump();
            }
        }
    }
}
