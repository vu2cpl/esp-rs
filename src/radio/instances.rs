//! The public list of receivers for the "Choose receiver" screen: UberSDR
//! ones in Uber Receiver mode (madpsy's `src/app/instances.cpp`,
//! `screen_picker.cpp`), OpenWebRX ones in OWRX Receiver mode. The list
//! holds one kind at a time, the mode's.
//!
//! The directory is `https://instances.ubersdr.org/api/instances?
//! online_only=true&minimal=true` (checked 2026-11-26): HTTPS only, TLS 1.3
//! with AES-128-GCM, HTTP/1.1 only (HTTP/1.0 answers `426`), the body
//! chunked, about 28 KB of JSON for 74 receivers:
//! `{"count":74,"instances":[{"callsign":..,"location":..,"distance":..,
//! "public_url":..,"max_clients":..,"available_clients":..},..]}`.
//! `distance` is km from where the request came from (the server looks the
//! caller's address up), so "closest first" needs no location setting on
//! the dial: at home the home receiver is first, elsewhere whatever is near.
//!
//! The body is never held whole: it is un-chunked and cut into its objects
//! as it arrives, and each object becomes one [`Inst`] in PSRAM.
//!
//! OpenWebRX receivers come from a copy of receiverbook.de's list that a
//! daily GitHub Action keeps at `https://vu2cpl.com/owrx/list.json`
//! (receiverbook.de itself speaks only TLS 1.2, which the dial cannot):
//! `{"count":..,"instances":[{"callsign":..,"location":..,"public_url":..,
//! "lat":..,"lon":..},..]}`, about 430 receivers and 52 KB. It carries no
//! distance, so the dial works it out from the shack ([`HOME`]); only the
//! closest [`MAX`] are kept.
//!
//! The fetch is a third TLS link. Over the tunnel the audio and spectrum
//! links leave about 22 KB of heap, not enough to be sure of a third, so
//! while the heap is that low the two are stopped for the fetch ([`hold`]):
//! the sound stops for a few seconds while the list loads.

use core::cell::RefCell;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use heapless::{String, Vec};

use crate::net::{Conn, NetErr, Server, TlsMem};

const HOST: &str = "instances.ubersdr.org";
const PATH: &str = "/api/instances?online_only=true&minimal=true";
/// The OpenWebRX list (vu2cpl.github.io `owrx/refresh.py`).
const OWRX_HOST: &str = "vu2cpl.com";
const OWRX_PATH: &str = "/owrx/list.json";
/// Receivers kept, closest first (74 UberSDR, 428 OpenWebRX on 2026-12-01).
pub const MAX: usize = 200;
/// Below this much free heap the receiver's own links make way for the fetch.
const HEAP_NEED: usize = 40_000;

/// One receiver.
#[derive(Clone, Debug, Default)]
pub struct Inst {
    pub call: String<12>,
    pub loc: String<28>,
    /// As the setup page takes it (`owrx:` in front for an OpenWebRX
    /// receiver, so `net::Server::parse` tells the kinds apart).
    pub url: String<72>,
    /// An OpenWebRX receiver (no free/places figures).
    pub owrx: bool,
    /// Free places / places.
    pub free: u8,
    pub max: u8,
    /// From here, km (`u16::MAX` = not given).
    pub km: u16,
}

type List = Vec<Inst, MAX>;

/// Buffers in PSRAM (main.rs places them). All-zero is a valid `InstMem`.
pub struct InstMem {
    pub list: List,
    pub rx: [u8; 8192],
    pub tx: [u8; 512],
    /// What a read returned.
    pub chunk: [u8; 1024],
    /// The JSON object being collected.
    pub obj: [u8; 1024],
    pub tls: TlsMem,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Never fetched.
    None,
    Fetching,
    Ready,
    Failed,
}

static LIST: Mutex<CriticalSectionRawMutex, RefCell<Option<&'static mut List>>> = Mutex::new(RefCell::new(None));
static STATE: AtomicU8 = AtomicU8::new(0);
static COUNT: AtomicU32 = AtomicU32::new(0);
/// Counts every change to the list or its state (the screen redraws on it).
static VERSION: AtomicU32 = AtomicU32::new(0);
static HOLD: AtomicBool = AtomicBool::new(false);
/// The list holds OpenWebRX receivers (else UberSDR ones).
static OF_OWRX: AtomicBool = AtomicBool::new(false);
static FETCH: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static RECONNECT: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The receiver could not be reached: the screen should offer the list.
/// (Set by `receiver.rs`, taken by the UI.)
pub static OFFER: AtomicBool = AtomicBool::new(false);

pub fn state() -> State {
    match STATE.load(Ordering::Relaxed) {
        1 => State::Fetching,
        2 => State::Ready,
        3 => State::Failed,
        _ => State::None,
    }
}

fn set_state(s: State) {
    STATE.store(s as u8, Ordering::Relaxed);
    VERSION.fetch_add(1, Ordering::Relaxed);
}

pub fn count() -> usize {
    COUNT.load(Ordering::Relaxed) as usize
}

pub fn version() -> u32 {
    VERSION.load(Ordering::Relaxed)
}

/// Receiver `i` of the list, closest first.
pub fn get(i: usize) -> Option<Inst> {
    LIST.lock(|l| l.borrow().as_ref().and_then(|l| l.get(i).cloned()))
}

/// The receiver's audio and spectrum links must stay closed now.
pub fn hold() -> bool {
    HOLD.load(Ordering::Relaxed)
}

/// Make `need` bytes of heap free for another HTTPS fetch (a firmware
/// update): hold the receiver's links, as a list fetch does, for up to 3 s.
/// [`let_go`] lets them connect again.
pub async fn make_room(need: usize) {
    if esp_alloc::HEAP.free() >= need {
        return;
    }
    HOLD.store(true, Ordering::Relaxed);
    let t0 = Instant::now();
    while esp_alloc::HEAP.free() < need && t0.elapsed() < Duration::from_secs(3) {
        Timer::after(Duration::from_millis(100)).await;
    }
}

pub fn let_go() {
    HOLD.store(false, Ordering::Relaxed);
}

/// The list is of the kind the mode uses (else it wants fetching).
pub fn for_mode() -> bool {
    OF_OWRX.load(Ordering::Relaxed) == owrx_mode()
}

fn owrx_mode() -> bool {
    crate::radio::receiver::OWRX.load(Ordering::Relaxed)
}

/// Fetch the list (again).
pub fn fetch() {
    set_state(State::Fetching);
    FETCH.signal(());
}

/// Use this server from now on (`""` = home), in the mode's own setting:
/// saved, and the receiver's links reconnect to it at once. Called from the
/// UI (core 1): the save itself happens on core 0.
pub fn choose(url: &str) {
    let owrx = owrx_mode();
    crate::shared::update_soon(
        |s| {
            if owrx {
                s.owrx_server.clear();
                let _ = s.owrx_server.push_str(url.strip_prefix(crate::net::OWRX).unwrap_or(url));
            } else {
                s.uber_server.clear();
                let _ = s.uber_server.push_str(url);
            }
        },
        false,
    );
    log::info!("receivers: chosen {}", if url.is_empty() { "home" } else { url });
    OFFER.store(false, Ordering::Relaxed);
    RECONNECT.signal(());
}

pub async fn run(stack: Stack<'static>, mem: &'static mut InstMem) -> ! {
    let InstMem { list, rx, tx, chunk, obj, tls } = mem;
    list.clear();
    LIST.lock(|l| *l.borrow_mut() = Some(list));
    loop {
        match select(FETCH.wait(), RECONNECT.wait()).await {
            Either::First(()) => {
                stack.wait_config_up().await;
                LIST.lock(|l| {
                    if let Some(l) = l.borrow_mut().as_mut() {
                        l.clear();
                    }
                });
                COUNT.store(0, Ordering::Relaxed);
                set_state(State::Fetching);
                let free = esp_alloc::HEAP.free();
                if free < HEAP_NEED {
                    // Stop the receiver's links and wait for their memory.
                    HOLD.store(true, Ordering::Relaxed);
                    let t0 = Instant::now();
                    while esp_alloc::HEAP.free() < HEAP_NEED && t0.elapsed() < Duration::from_secs(3) {
                        Timer::after(Duration::from_millis(100)).await;
                    }
                    log::info!("receivers: heap {free} B, links held, now {} B", esp_alloc::HEAP.free());
                }
                let t0 = Instant::now();
                let owrx = owrx_mode();
                OF_OWRX.store(owrx, Ordering::Relaxed);
                let (host, path) = if owrx { (OWRX_HOST, OWRX_PATH) } else { (HOST, PATH) };
                let r = with_timeout(Duration::from_secs(25), get_list(stack, host, path, owrx, rx, tx, chunk, obj, tls)).await;
                HOLD.store(false, Ordering::Relaxed);
                match r {
                    Ok(Ok(())) if count() > 0 => {
                        log::info!("receivers: {} in {} ms", count(), t0.elapsed().as_millis());
                        set_state(State::Ready);
                    }
                    r => {
                        log::warn!("receivers: list not fetched: {r:?} ({} read)", count());
                        // Part of a list is still a list.
                        set_state(if count() > 0 { State::Ready } else { State::Failed });
                    }
                }
            }
            Either::Second(()) => {
                // Long enough for both links to see it and close.
                HOLD.store(true, Ordering::Relaxed);
                Timer::after(Duration::from_millis(1200)).await;
                HOLD.store(false, Ordering::Relaxed);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn get_list(
    stack: Stack<'static>,
    host: &str,
    path: &str,
    owrx: bool,
    rx: &mut [u8],
    tx: &mut [u8],
    chunk: &mut [u8],
    obj: &mut [u8],
    tls: &mut TlsMem,
) -> Result<(), NetErr> {
    let srv = Server::https(host);
    let mut sock = Conn::open(stack, &srv, rx, tx, tls).await?;
    let mut req: String<256> = String::new();
    let _ = write!(
        req,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        crate::audio::UA
    );
    sock.write_all(req.as_bytes()).await?;
    let mut p = Parser::new();
    // OpenWebRX distances: from the dial's locator setting (none if blank).
    let home = crate::shared::with_settings(|s| crate::settings::locator_pos(&s.locator));
    let r = loop {
        match sock.read(chunk).await {
            // The end: fine if the body was complete (or was not chunked).
            Ok(0) | Err(_) => break if p.complete() { Ok(()) } else { Err(NetErr::Io) },
            Ok(n) => {
                for &b in &chunk[..n] {
                    if let Some(len) = p.byte(b, obj) {
                        add(&obj[..len], owrx, home);
                    }
                }
                if p.bad {
                    break Err(NetErr::Io);
                }
                if p.body == Body::Done {
                    break Ok(());
                }
            }
        }
    };
    sock.abort();
    r
}

/// Put a receiver in the list, closest first (a full list drops its farthest).
fn add(obj: &[u8], owrx: bool, home: Option<(f32, f32)>) {
    let Some(inst) = (if owrx { parse_owrx(obj, home) } else { parse(obj) }) else { return };
    LIST.lock(|l| {
        if let Some(l) = l.borrow_mut().as_mut() {
            let at = l.iter().position(|x| x.km > inst.km).unwrap_or(l.len());
            if at == MAX {
                return;
            }
            if l.is_full() {
                l.pop();
            }
            if l.insert(at, inst).is_ok() {
                COUNT.store(l.len() as u32, Ordering::Relaxed);
            }
        }
    });
    VERSION.fetch_add(1, Ordering::Relaxed);
}

// ------------------------------------------------------------ the reply

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Body {
    /// Still in the reply's headers.
    Head,
    /// Not chunked: everything is body, to the close.
    Plain,
    /// A chunk's size line (hex; anything after `;` is ignored).
    Size { n: u32, ext: bool },
    Data(u32),
    /// The line end after a chunk.
    DataEnd,
    Done,
}

/// Takes the reply a byte at a time: headers, chunks, and the JSON objects
/// one level inside the outer one.
struct Parser {
    body: Body,
    /// The headers so far are these many bytes of the object buffer.
    head: usize,
    bad: bool,
    in_str: bool,
    esc: bool,
    depth: u8,
    /// Bytes of the current object collected (`usize::MAX` = too long).
    len: usize,
}

impl Parser {
    fn new() -> Self {
        Self { body: Body::Head, head: 0, bad: false, in_str: false, esc: false, depth: 0, len: 0 }
    }

    fn complete(&self) -> bool {
        matches!(self.body, Body::Plain | Body::Done) && self.depth == 0 && !self.bad
    }

    /// One byte of the reply. `Some(len)`: `obj[..len]` is a whole object.
    fn byte(&mut self, b: u8, obj: &mut [u8]) -> Option<usize> {
        match self.body {
            Body::Head => {
                if self.head >= obj.len() {
                    self.bad = true;
                    return None;
                }
                obj[self.head] = b;
                self.head += 1;
                let h = &obj[..self.head];
                if h.ends_with(b"\r\n\r\n") {
                    if !h.starts_with(b"HTTP/1.1 200") {
                        log::warn!("receivers: {}", core::str::from_utf8(&h[..h.len().min(40)]).unwrap_or("?").trim_end());
                        self.bad = true;
                        return None;
                    }
                    let chunked = h
                        .split(|c| *c == b'\n')
                        .any(|l| l.len() >= 26 && l[..18].eq_ignore_ascii_case(b"transfer-encoding:") && contains(l, b"chunked"));
                    self.body = if chunked { Body::Size { n: 0, ext: false } } else { Body::Plain };
                }
                None
            }
            Body::Plain => self.json(b, obj),
            Body::Size { n, ext } => {
                self.body = match b {
                    b'\n' if n == 0 => Body::Done,
                    b'\n' => Body::Data(n),
                    b';' => Body::Size { n, ext: true },
                    _ if ext => Body::Size { n, ext },
                    _ => match (b as char).to_digit(16) {
                        Some(d) => Body::Size { n: n.saturating_mul(16).saturating_add(d), ext },
                        None => Body::Size { n, ext },
                    },
                };
                None
            }
            Body::Data(n) => {
                self.body = if n > 1 { Body::Data(n - 1) } else { Body::DataEnd };
                self.json(b, obj)
            }
            Body::DataEnd => {
                if b == b'\n' {
                    self.body = Body::Size { n: 0, ext: false };
                }
                None
            }
            Body::Done => None,
        }
    }

    /// One byte of the JSON: collects each object at brace depth 2.
    fn json(&mut self, b: u8, obj: &mut [u8]) -> Option<usize> {
        if self.depth >= 2 {
            if self.len < obj.len() {
                obj[self.len] = b;
                self.len += 1;
            } else {
                self.len = usize::MAX;
            }
        }
        if self.in_str {
            if self.esc {
                self.esc = false;
            } else if b == b'\\' {
                self.esc = true;
            } else if b == b'"' {
                self.in_str = false;
            }
            return None;
        }
        match b {
            b'"' => self.in_str = true,
            b'{' => {
                self.depth = self.depth.saturating_add(1);
                if self.depth == 2 {
                    obj[0] = b;
                    self.len = 1;
                }
            }
            b'}' => {
                self.depth = self.depth.saturating_sub(1);
                if self.depth == 1 {
                    let len = core::mem::take(&mut self.len);
                    return (len != usize::MAX).then_some(len);
                }
            }
            _ => {}
        }
        None
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// The bytes after `"key":` in a flat JSON object.
fn field<'a>(obj: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let k = key.as_bytes();
    let mut i = 0;
    while i + k.len() + 3 <= obj.len() {
        if obj[i] == b'"' && obj[i + 1..].starts_with(k) && obj[i + 1 + k.len()..].starts_with(b"\":") {
            let mut v = &obj[i + k.len() + 3..];
            while let [b' ', rest @ ..] = v {
                v = rest;
            }
            return Some(v);
        }
        i += 1;
    }
    None
}

/// A number field, rounded down to a whole number.
fn num(obj: &[u8], key: &str) -> Option<u32> {
    let v = field(obj, key)?;
    let digits = v.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    core::str::from_utf8(&v[..digits]).ok()?.parse().ok()
}

/// A string field as plain ASCII: escapes undone, accented Latin letters
/// to their base letter, anything else that is not ASCII left out (the
/// panel's font has only ASCII).
fn text<const N: usize>(obj: &[u8], key: &str) -> Option<String<N>> {
    let v = field(obj, key)?;
    let [b'"', v @ ..] = v else { return None };
    let mut out: String<N> = String::new();
    let mut i = 0;
    while i < v.len() {
        let b = v[i];
        i += 1;
        let c = match b {
            b'"' => break,
            b'\\' => {
                let e = *v.get(i)?;
                i += 1;
                match e {
                    b'u' => {
                        let code = core::str::from_utf8(v.get(i..i + 4)?).ok().and_then(|h| u32::from_str_radix(h, 16).ok())?;
                        i += 4;
                        match latin(code) {
                            Some(c) => c,
                            None => continue,
                        }
                    }
                    b'n' | b't' | b'r' => ' ',
                    e => e as char,
                }
            }
            0x00..=0x1f => ' ',
            0x20..=0x7e => b as char,
            0xc2 | 0xc3 => {
                let n = *v.get(i)? as u32;
                i += 1;
                match latin(((b as u32 & 0x1f) << 6) | (n & 0x3f)) {
                    Some(c) => c,
                    None => continue,
                }
            }
            // Other UTF-8: skip the rest of the character too.
            _ => {
                while v.get(i).is_some_and(|c| c & 0xc0 == 0x80) {
                    i += 1;
                }
                continue;
            }
        };
        if out.push(c).is_err() {
            break;
        }
    }
    let t = out.trim();
    let mut s: String<N> = String::new();
    let _ = s.push_str(t);
    Some(s)
}

/// A Latin-1 accented letter's base letter.
fn latin(code: u32) -> Option<char> {
    Some(match code {
        0x20..=0x7e => code as u8 as char,
        0xc0..=0xc5 => 'A',
        0xc7 => 'C',
        0xc8..=0xcb => 'E',
        0xcc..=0xcf => 'I',
        0xd1 => 'N',
        0xd2..=0xd6 | 0xd8 => 'O',
        0xd9..=0xdc => 'U',
        0xdf => 's',
        0xe0..=0xe5 => 'a',
        0xe7 => 'c',
        0xe8..=0xeb => 'e',
        0xec..=0xef => 'i',
        0xf1 => 'n',
        0xf2..=0xf6 | 0xf8 => 'o',
        0xf9..=0xfc => 'u',
        0xfd | 0xff => 'y',
        _ => return None,
    })
}

/// One of the list's objects.
fn parse(obj: &[u8]) -> Option<Inst> {
    // A longer address than the setting holds cannot be chosen: leave it out.
    let url: String<80> = text(obj, "public_url")?;
    let url = url.trim_end_matches('/');
    if url.is_empty() || url.len() > 64 {
        return None;
    }
    let mut u: String<72> = String::new();
    let _ = u.push_str(url);
    let call: String<12> = text(obj, "callsign")?;
    if call.is_empty() {
        return None;
    }
    Some(Inst {
        call,
        loc: text(obj, "location").unwrap_or_default(),
        url: u,
        owrx: false,
        free: num(obj, "available_clients").unwrap_or(0).min(255) as u8,
        max: num(obj, "max_clients").unwrap_or(0).min(255) as u8,
        km: num(obj, "distance").map_or(u16::MAX, |k| k.min(65_534) as u16),
    })
}

/// A signed decimal field (latitude, longitude).
fn float(obj: &[u8], key: &str) -> Option<f32> {
    let v = field(obj, key)?;
    let n = v.iter().take_while(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.')).count();
    core::str::from_utf8(&v[..n]).ok()?.parse().ok()
}

/// Great-circle distance from `home` (lat, lon), km.
fn km_from_home(home: (f32, f32), lat: f32, lon: f32) -> u16 {
    let r = |d: f32| d * core::f32::consts::PI / 180.0;
    let (la1, la2) = (r(home.0), r(lat));
    let (dla, dlo) = (la2 - la1, r(lon - home.1));
    let (s1, s2) = (libm::sinf(dla / 2.0), libm::sinf(dlo / 2.0));
    let a = s1 * s1 + libm::cosf(la1) * libm::cosf(la2) * s2 * s2;
    let km = 2.0 * 6371.0 * libm::asinf(libm::sqrtf(a.clamp(0.0, 1.0)));
    km.clamp(0.0, 65_534.0) as u16
}

/// One of the OpenWebRX list's objects.
fn parse_owrx(obj: &[u8], home: Option<(f32, f32)>) -> Option<Inst> {
    let url: String<80> = text(obj, "public_url")?;
    let url = url.trim_end_matches('/');
    if url.is_empty() || url.len() + crate::net::OWRX.len() > 72 {
        return None;
    }
    let mut u: String<72> = String::new();
    let _ = u.push_str(crate::net::OWRX);
    let _ = u.push_str(url);
    let call: String<12> = text(obj, "callsign")?;
    if call.is_empty() {
        return None;
    }
    let km = match (home, float(obj, "lat"), float(obj, "lon")) {
        (Some(h), Some(la), Some(lo)) => km_from_home(h, la, lo),
        _ => u16::MAX,
    };
    // No place given (most of India's): the receiver's host tells them apart.
    let mut loc: String<28> = text(obj, "location").unwrap_or_default();
    if loc.is_empty() {
        let host = url.split_once("://").map_or(url, |(_, h)| h);
        for c in host.chars().take(28) {
            let _ = loc.push(c);
        }
    }
    Some(Inst { call, loc, url: u, owrx: true, free: 0, max: 0, km })
}
