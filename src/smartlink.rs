//! FlexRadio SmartLink: reaching the 6600 away from home without the VPN.
//!
//! The steps (as FlexLib, AetherSDR and rx-hub do them; checked from the
//! Mac with `tools/flex/smartlink_probe.py` and `tools/tls12test`,
//! 2026-12-01):
//!
//! 1. The account's refresh token (setting `sl_token`, from a sign-in on
//!    the Mac: the password never comes to the dial) is traded at Auth0
//!    (`frtest.auth0.com`, TLS 1.3) for a short-lived id token.
//! 2. `smartlink.flexradio.com:443` (TLS 1.3): `application register` with
//!    the id token; the server answers with the account's radios; then
//!    `application connect serial=… hole_punch_port=…`, and the radio,
//!    told by the server, answers `radio connect_ready handle=…`.
//! 3. The radio's public TLS port (4994; **TLS 1.2 only**, so
//!    `crate::tls12`): `wan validate handle=…`, then the usual API. The
//!    server link is closed first: the radio link does not need it (tested
//!    75 s with it closed), and one TLS link at a time leaves more heap.
//!
//! Streams (audio, panadapter) come over UDP to the radio's public UDP
//! port: the dial sends `client udp_register handle=0x…` packets there from
//! its stream port, which opens the way back through both NATs
//! (`flexaudio.rs`).

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

extern crate alloc;

use embassy_net::{Ipv4Address, Stack};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_sync::signal::Signal;
use heapless::String;

use crate::net::{Conn, NetErr, Server, TlsMem};

const AUTH0_HOST: &str = "frtest.auth0.com";
/// SmartSDR's public Auth0 application id, as FlexLib, AetherSDR and rx-hub
/// use.
const CLIENT_ID: &str = "4Y9fEIIsVYyQo5u6jr7yBWc4lV5ugC2m";
const SERVER_HOST: &str = "smartlink.flexradio.com";

/// The buffers (in PSRAM, inside the Flex link's `LinkMem`). All-zero is a
/// valid `SlMem`.
pub struct SlMem {
    pub tls: TlsMem,
    pub rx: [u8; 4096],
    pub tx: [u8; 2048],
    /// The sign-in answer, then the server's lines.
    pub buf: [u8; 8192],
    /// The id token.
    pub id: [u8; 3072],
}

/// The radio, as the SmartLink server gives it.
pub struct Radio {
    pub ip: Ipv4Address,
    pub tls_port: u16,
    pub udp_port: u16,
    /// For `wan validate handle=`: 67 characters from the server
    /// (2026-12-01; 24 cut it short and the radio dropped the link).
    pub handle: String<128>,
    pub name: String<24>,
}

/// One of the account's radios, for the menu's picker.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String<24>,
    pub model: String<16>,
    /// The server's word: Available, In_Use, ...
    pub status: String<16>,
}

/// The most radios the picker lists.
pub const MAX_RADIOS: usize = 4;
pub type Radios = heapless::Vec<Entry, MAX_RADIOS>;

/// The account's radios as the server last listed them. On the heap: in
/// static RAM they cost core 0's stack 400 B (2026-12-01).
static RADIOS: Mutex<CriticalSectionRawMutex, RefCell<Option<alloc::boxed::Box<Radios>>>> = Mutex::new(RefCell::new(None));
/// The list: 0 never asked, 1 fetching, 2 ready, 3 failed (see [`why`]).
static LIST: AtomicU8 = AtomicU8::new(0);
static WHY: Mutex<CriticalSectionRawMutex, core::cell::Cell<&'static str>> = Mutex::new(core::cell::Cell::new(""));
/// Goes up whenever the list or its state changes (the menu redraws).
static VERSION: AtomicU32 = AtomicU32::new(0);
static FETCH: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// A SmartLink sign-in is running (the Flex link's, or the list's): the
/// other waits, so there is never more than one TLS link of ours at once.
static BUSY: AtomicBool = AtomicBool::new(false);
/// The radio of the SmartLink session now (empty = none).
static CURRENT: Mutex<CriticalSectionRawMutex, RefCell<String<24>>> = Mutex::new(RefCell::new(String::new()));

pub fn radios() -> Radios {
    RADIOS.lock(|r| r.borrow().as_deref().cloned().unwrap_or_default())
}

/// 0 never asked, 1 fetching, 2 ready, 3 failed.
pub fn list_state() -> u8 {
    LIST.load(Ordering::Relaxed)
}

/// Why the last fetch failed.
pub fn why() -> &'static str {
    WHY.lock(|w| w.get())
}

pub fn version() -> u32 {
    VERSION.load(Ordering::Relaxed)
}

/// Wait up to `within` for `need` bytes free on the heap. A SmartLink link
/// opened short of heap panicked the dial on a radio switch (2026-12-01:
/// the list's own sign-in and a settings save held it), or froze it when
/// the Wi-Fi driver ran out instead.
pub async fn heap_room(need: usize, within: embassy_time::Duration) -> bool {
    let t0 = embassy_time::Instant::now();
    loop {
        let free = esp_alloc::HEAP.free();
        if free >= need {
            return true;
        }
        if t0.elapsed() >= within {
            log::warn!("smartlink: heap {free} B free, {need} B wanted");
            return false;
        }
        embassy_time::Timer::after(embassy_time::Duration::from_millis(200)).await;
    }
}

/// Heap the radio list's sign-in wants free first (two TLS 1.3 links one
/// after the other, about 18 KB at most, and room left for Wi-Fi).
const LIST_NEED: usize = 26 * 1024;

/// Ask for the account's radios (the menu's picker opened).
pub fn fetch() {
    set_list(1, "");
    FETCH.signal(());
}

fn set_list(state: u8, why: &'static str) {
    LIST.store(state, Ordering::Relaxed);
    WHY.lock(|w| w.set(why));
    VERSION.fetch_add(1, Ordering::Relaxed);
}

/// The radio setting (`sl_radio`) the SmartLink session was opened with
/// (empty = none): the session reconnects when the setting changes.
pub fn current() -> String<24> {
    CURRENT.lock(|c| c.borrow().clone())
}

pub fn set_current(name: &str) {
    CURRENT.lock(|c| {
        let mut c = c.borrow_mut();
        c.clear();
        let _ = c.push_str(&name[..name.len().min(24)]);
    });
}

fn cut(t: &str, n: usize) -> &str {
    let mut n = n.min(t.len());
    while !t.is_char_boundary(n) {
        n -= 1;
    }
    &t[..n]
}

/// Keep the list the server sent (`radio list …|…`).
fn keep_list(list: &str) {
    let mut v = alloc::boxed::Box::new(Radios::new());
    for part in list.split('|') {
        if kv(part, "serial").unwrap_or("").is_empty() {
            continue;
        }
        let mut e = Entry::default();
        let _ = e.name.push_str(cut(kv(part, "radio_name").or(kv(part, "name")).unwrap_or("?"), 24));
        let _ = e.model.push_str(cut(kv(part, "model").unwrap_or(""), 16));
        let _ = e.status.push_str(cut(kv(part, "status").unwrap_or(""), 16));
        let _ = v.push(e);
    }
    RADIOS.lock(|r| *r.borrow_mut() = Some(v));
    set_list(2, "");
}

/// The radio on the LAN (its `nickname`, from its status on a direct or VPN
/// session; empty = not seen yet).
static LAN: Mutex<CriticalSectionRawMutex, RefCell<String<24>>> = Mutex::new(RefCell::new(String::new()));

pub fn set_lan(name: &str) {
    LAN.lock(|l| {
        let mut l = l.borrow_mut();
        if l.as_str() != name {
            l.clear();
            let _ = l.push_str(cut(name, 24));
            log::info!("smartlink: the radio on the LAN is {name}");
        }
    });
}

/// The SmartLink session is on the radio on the LAN (by name; false while
/// that isn't known).
pub fn current_is_lan() -> bool {
    let cur = current();
    LAN.lock(|l| {
        let l = l.borrow();
        !l.is_empty() && cur.trim().eq_ignore_ascii_case(l.trim())
    })
}

/// How the Flex link uses SmartLink now: 0 off, 1 auto, 2 always; off
/// while no token is set. On Auto, a chosen radio that is not the one on
/// the LAN counts as Always: it can only be reached over SmartLink (Manoj
/// picked the 6400 on Auto and nothing happened, 2026-12-01).
pub fn mode() -> u8 {
    let (m, pick) = crate::shared::with_settings(|s| (if s.sl_token.is_empty() { 0 } else { s.sl_mode.min(2) }, s.sl_radio.clone()));
    if m == 1 && LAN.lock(|l| { let l = l.borrow(); !l.is_empty() && !l.eq_ignore_ascii_case(pick.trim()) }) {
        return 2;
    }
    m
}

fn find<'a>(hay: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let at = hay.windows(key.len()).position(|w| w == key)? + key.len();
    let end = hay[at..].iter().position(|&b| b == b'"')? + at;
    Some(&hay[at..end])
}

/// `key=value` out of a space-separated SmartLink line.
fn kv<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_ascii_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

/// Read until the peer closes or `buf` is full; how much arrived.
async fn read_all(c: &mut Conn<'_>, buf: &mut [u8]) -> usize {
    let mut n = 0;
    while n < buf.len() {
        match c.read(&mut buf[n..]).await {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    n
}

/// Step 1: the refresh token for an id token (in `m.id`; its length).
async fn id_token(stack: Stack<'static>, m: &mut SlMem) -> Result<usize, &'static str> {
    // One sign-in at a time (the Flex link's and the list's).
    while BUSY.swap(true, Ordering::Acquire) {
        embassy_time::Timer::after(embassy_time::Duration::from_millis(200)).await;
    }
    // BUSY also pauses Home Assistant and the meter feeds: give their links
    // a moment to close and hand their memory back.
    let _ = heap_room(SIGN_IN_NEED, embassy_time::Duration::from_secs(3)).await;
    let r = id_token_inner(stack, m).await;
    if r.is_err() {
        BUSY.store(false, Ordering::Release);
    }
    r
}

/// The other half of [`id_token`]'s lock: the caller's server link is
/// closed. Also called after a time-out dropped a sign-in part-way.
pub fn done() {
    BUSY.store(false, Ordering::Release);
}

/// A sign-in is running (Auth0 or the SmartLink server): other links hold
/// off until it ends.
pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// Heap a sign-in wants free: two TLS 1.3 links one after the other and
/// room for Wi-Fi.
const SIGN_IN_NEED: usize = 26 * 1024;

async fn id_token_inner(stack: Stack<'static>, m: &mut SlMem) -> Result<usize, &'static str> {
    let token: String<96> = crate::shared::with_settings(|s| s.sl_token.clone());
    if token.is_empty() || token.bytes().any(|b| b == b'"' || b == b'\\' || b < b' ') {
        return Err("SmartLink: no token");
    }
    let SlMem { tls, rx, tx, buf, id } = m;
    let mut c = Conn::open(stack, &Server::https(AUTH0_HOST), rx, tx, tls).await.map_err(|e| match e {
        NetErr::Dns => "SmartLink: no DNS",
        _ => "SmartLink: sign-in unreachable",
    })?;
    let mut body: String<320> = String::new();
    let _ = core::fmt::Write::write_fmt(
        &mut body,
        format_args!("{{\"grant_type\":\"refresh_token\",\"refresh_token\":\"{token}\",\"client_id\":\"{CLIENT_ID}\"}}"),
    );
    let mut req: String<640> = String::new();
    // HTTP/1.0: the answer comes whole, never chunked.
    let _ = core::fmt::Write::write_fmt(
        &mut req,
        format_args!(
            "POST /oauth/token HTTP/1.0\r\nHost: {AUTH0_HOST}\r\nUser-Agent: ESPDial\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    c.write_all(req.as_bytes()).await.map_err(|_| "SmartLink: sign-in failed")?;
    let n = read_all(&mut c, &mut buf[..]).await;
    c.abort();
    let ans = &buf[..n];
    let ok = ans.starts_with(b"HTTP/1.1 200") || ans.starts_with(b"HTTP/1.0 200");
    if !ok {
        let status = core::str::from_utf8(&ans[..ans.len().min(12)]).unwrap_or("?");
        let why = find(ans, b"\"error_description\":\"").and_then(|w| core::str::from_utf8(w).ok()).unwrap_or("");
        log::warn!("smartlink: sign-in refused: {status} {why}");
        return Err(if n == 0 { "SmartLink: sign-in failed" } else { "SmartLink: sign in again" });
    }
    // Auth0 may hand out a new refresh token: keep it.
    if let Some(new) = find(ans, b"\"refresh_token\":\"").and_then(|w| core::str::from_utf8(w).ok()) {
        if !new.is_empty() && new != token.as_str() && new.len() <= 96 {
            let mut t: String<96> = String::new();
            let _ = t.push_str(new);
            crate::shared::update_soon(move |s| s.sl_token = t, false);
            log::info!("smartlink: new refresh token saved");
        }
    }
    let Some(tok) = find(ans, b"\"id_token\":\"") else {
        return Err("SmartLink: no id token");
    };
    if tok.len() > id.len() {
        return Err("SmartLink: id token too long");
    }
    id[..tok.len()].copy_from_slice(tok);
    Ok(tok.len())
}

/// The next whole line from the server (into `buf[..have]`, `have` bytes
/// already there); returns its length, and `buf` keeps what follows it.
/// The caller moves the rest down with [`drop_line`].
async fn next_line(c: &mut Conn<'_>, buf: &mut [u8], have: &mut usize) -> Result<usize, &'static str> {
    loop {
        if let Some(i) = buf[..*have].iter().position(|&b| b == b'\n') {
            return Ok(i);
        }
        if *have == buf.len() {
            return Err("SmartLink: line too long");
        }
        match c.read(&mut buf[*have..]).await {
            Ok(0) | Err(_) => return Err("SmartLink: server closed"),
            Ok(k) => *have += k,
        }
    }
}

fn drop_line(buf: &mut [u8], have: &mut usize, len: usize) {
    buf.copy_within(len + 1..*have, 0);
    *have -= len + 1;
}

/// The whole of steps 1 and 2: where the radio is and the handle it will
/// accept. `hole_punch` is the dial's stream port.
pub async fn connect(stack: Stack<'static>, m: &mut SlMem, hole_punch: u16) -> Result<Radio, &'static str> {
    let r = connect_inner(stack, m, hole_punch).await;
    done();
    r
}

/// Fetch the account's radios for the menu, whenever [`fetch`] asks.
pub async fn list_task(stack: Stack<'static>, m: &'static mut SlMem) -> ! {
    loop {
        FETCH.wait().await;
        if crate::shared::with_settings(|s| s.sl_token.is_empty()) {
            set_list(3, "no token: settings page");
            continue;
        }
        if !heap_room(LIST_NEED, embassy_time::Duration::from_secs(5)).await {
            set_list(3, "SmartLink: low memory, try again");
            continue;
        }
        let r = embassy_time::with_timeout(embassy_time::Duration::from_secs(40), alloc::boxed::Box::pin(list_once(stack, m))).await;
        done();
        match r {
            Ok(Ok(())) => log::info!("smartlink: the account lists {} radios", radios().len()),
            Ok(Err(why)) => {
                log::warn!("smartlink: radio list: {why}");
                set_list(3, why);
            }
            Err(_) => set_list(3, "SmartLink: timed out"),
        }
    }
}

async fn list_once(stack: Stack<'static>, m: &mut SlMem) -> Result<(), &'static str> {
    let id_len = id_token(stack, m).await?;
    let SlMem { tls, rx, tx, buf, id } = m;
    let (mut c, mut have) = register(stack, tls, rx, tx, buf, id, id_len).await?;
    loop {
        let len = next_line(&mut c, buf, &mut have).await?;
        let line = core::str::from_utf8(&buf[..len]).unwrap_or("").trim_end();
        if line.starts_with("application registration_invalid") {
            c.abort();
            return Err("SmartLink: token refused");
        }
        if let Some(list) = line.strip_prefix("radio list") {
            keep_list(list);
            c.abort();
            return Ok(());
        }
        drop_line(buf, &mut have, len);
    }
}

/// Open the server link and register with the id token (`id[..id_len]`,
/// wiped after). Returns the link and how much of `buf` holds unread text.
async fn register<'a>(
    stack: Stack<'static>,
    tls: &'a mut TlsMem,
    rx: &'a mut [u8],
    tx: &'a mut [u8],
    buf: &mut [u8],
    id: &mut [u8],
    id_len: usize,
) -> Result<(Conn<'a>, usize), &'static str> {
    let mut c = Conn::open(stack, &Server::https(SERVER_HOST), rx, tx, tls)
        .await
        .map_err(|_| "SmartLink: server unreachable")?;
    const HEAD: &[u8] = b"application register name=ESPDial platform=ESP32 token=";
    let n = HEAD.len() + id_len + 1;
    if n > buf.len() {
        return Err("SmartLink: id token too long");
    }
    buf[..HEAD.len()].copy_from_slice(HEAD);
    buf[HEAD.len()..n - 1].copy_from_slice(&id[..id_len]);
    buf[n - 1] = b'\n';
    let r = c.write_all(&buf[..n]).await;
    id.fill(0);
    buf[..n].fill(0);
    r.map_err(|_| "SmartLink: server write failed")?;
    Ok((c, 0))
}

async fn connect_inner(stack: Stack<'static>, m: &mut SlMem, hole_punch: u16) -> Result<Radio, &'static str> {
    let t0 = embassy_time::Instant::now();
    let id_len = id_token(stack, m).await?;
    log::info!("smartlink: signed in ({} ms)", t0.elapsed().as_millis());
    let want: String<24> = crate::shared::with_settings(|s| s.sl_radio.clone());
    let SlMem { tls, rx, tx, buf, id } = m;
    let (mut c, mut have) = register(stack, tls, rx, tx, buf, id, id_len).await?;
    // The account's radios: the server sends the list unasked.
    let mut radio: Option<(Radio, String<24>)> = None;
    while radio.is_none() {
        let len = next_line(&mut c, buf, &mut have).await?;
        let line = core::str::from_utf8(&buf[..len]).unwrap_or("").trim_end();
        if line.starts_with("application registration_invalid") {
            c.abort();
            return Err("SmartLink: token refused");
        }
        if let Some(list) = line.strip_prefix("radio list") {
            keep_list(list);
            let mut names: String<96> = String::new();
            for part in list.split('|') {
                let serial = kv(part, "serial").unwrap_or("");
                if serial.is_empty() {
                    continue;
                }
                let name = kv(part, "radio_name").or(kv(part, "name")).unwrap_or("");
                let call = kv(part, "callsign").unwrap_or("");
                let _ = names.push_str(name);
                let _ = names.push(' ');
                let w = want.trim();
                // Blank (a new site): the first radio on the account.
                if !(w.is_empty() || w.eq_ignore_ascii_case(name) || w.eq_ignore_ascii_case(serial) || w.eq_ignore_ascii_case(call)) {
                    continue;
                }
                let port = |k: &str| kv(part, k).and_then(|v| v.parse::<i32>().ok()).filter(|p| (1..=65535).contains(p)).map(|p| p as u16);
                let ports = port("public_tls_port").zip(port("public_udp_port")).or_else(|| {
                    (kv(part, "upnp_supported") == Some("1"))
                        .then(|| port("public_upnp_tls_port").zip(port("public_upnp_udp_port")))
                        .flatten()
                });
                let Some((tls_port, udp_port)) = ports else {
                    c.abort();
                    return Err("SmartLink: radio has no port");
                };
                let Ok(ip) = kv(part, "public_ip").unwrap_or("").parse::<Ipv4Address>() else {
                    c.abort();
                    return Err("SmartLink: radio has no IP");
                };
                let mut n: String<24> = String::new();
                let _ = n.push_str(&name[..name.len().min(24)]);
                let mut s: String<24> = String::new();
                let _ = s.push_str(&serial[..serial.len().min(24)]);
                log::info!(
                    "smartlink: radio {name} [{serial}] at {ip}, TLS {tls_port}, UDP {udp_port}, status {}",
                    kv(part, "status").unwrap_or("?")
                );
                radio = Some((Radio { ip, tls_port, udp_port, handle: String::new(), name: n }, s));
                break;
            }
            if radio.is_none() {
                log::warn!("smartlink: no radio {} on the account (it lists: {})", want.as_str(), names.as_str());
                c.abort();
                return Err("SmartLink: radio not listed");
            }
        }
        drop_line(buf, &mut have, len);
    }
    let (mut radio, serial) = radio.unwrap();
    let mut cmd: String<96> = String::new();
    let _ = core::fmt::Write::write_fmt(&mut cmd, format_args!("application connect serial={serial} hole_punch_port={hole_punch}\n"));
    c.write_all(cmd.as_bytes()).await.map_err(|_| "SmartLink: server write failed")?;
    let until = embassy_time::Instant::now() + embassy_time::Duration::from_secs(15);
    loop {
        let len = match embassy_time::with_deadline(until, next_line(&mut c, buf, &mut have)).await {
            Ok(r) => r?,
            Err(_) => {
                c.abort();
                return Err("SmartLink: radio didn't answer");
            }
        };
        let line = core::str::from_utf8(&buf[..len]).unwrap_or("").trim_end();
        if line.starts_with("radio connect_ready") && kv(line, "serial").is_none_or(|s| s == serial.as_str()) {
            if let Some(h) = kv(line, "handle") {
                if h.len() > radio.handle.capacity() {
                    c.abort();
                    return Err("SmartLink: handle too long");
                }
                let _ = radio.handle.push_str(h);
                break;
            }
        }
        drop_line(buf, &mut have, len);
    }
    c.abort();
    log::info!("smartlink: radio ready ({} ms in all)", t0.elapsed().as_millis());
    Ok(radio)
}
