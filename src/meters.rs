//! LP-700 wattmeter and SPE amplifier, read from their servers on
//! the Node-RED Pi (LP-700-Server, forked from VU3ESV's; spe-remote, the
//! shack's rewrite of OH2GEK's SPE server). Listen
//! only: the dial never sends either of them a command.
//!
//! - LP-700-Server `ws://<host>:8089/ws`: `{"type":"telemetry",
//!   "data":{"power_avg_w":..,"power_peak_w":..,"swr":..,"alarm_tripped":..,
//!   "status_message":".."}}`, sent on change, heartbeats between.
//! - spe-remote `ws://<host>:8888/ws`: JSON state (`op_status`,
//!   `tx_status`, `band`, `p_out_avg`, `pa_temp`, `p_level`, `warnings`,
//!   `error`; several are strings with spaces), plus binary frames (the
//!   amp's screen), which are skipped.
//!
//! The UI shows the TX screen while [`transmitting`] says so.

use core::cell::RefCell;
use core::fmt::Write as _;

use embassy_net::{IpAddress, IpEndpoint, Ipv4Address, Stack, tcp::TcpSocket};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::{Read, Write};
use heapless::{String, Vec};

use crate::radio;

/// Where the two servers are by default (the shack, `shack.env`). The settings page
/// can name others (`lp700_host`, `spe_host`: `a.b.c.d` or `a.b.c.d:port`).
pub const LP700: ([u8; 4], u16) = (crate::shack::METERS, 8089);
pub const SPE: ([u8; 4], u16) = (crate::shack::METERS, 8888);

/// `a.b.c.d[:port]`; blank or unreadable gives `default`.
pub fn parse_addr(s: &str, default: ([u8; 4], u16)) -> ([u8; 4], u16) {
    let s = s.trim();
    let (h, p) = s.split_once(':').unwrap_or((s, ""));
    let mut ip = [0u8; 4];
    let mut parts = h.split('.');
    for b in ip.iter_mut() {
        match parts.next().and_then(|x| x.parse().ok()) {
            Some(v) => *b = v,
            None => return default,
        }
    }
    if parts.next().is_some() {
        return default;
    }
    let port = if p.is_empty() { default.1 } else { p.parse().unwrap_or(default.1) };
    (ip, port)
}

#[derive(Clone, Debug, Default)]
pub struct Meters {
    pub lp_up: bool,
    pub avg: f32,
    pub peak: f32,
    pub swr: f32,
    pub alarm: String<24>,
    /// Last LP-700 reading with power in it.
    pub lp_rf_at: Option<Instant>,

    pub spe_up: bool,
    pub oper: bool,
    pub spe_tx: bool,
    pub band: String<8>,
    pub out: f32,
    pub temp: i32,
    pub level: String<4>,
    /// The amp's warning or error, in short words ([`spe_words`]).
    pub warn: String<24>,
    /// `warn` is an error (the amp tripped), not a warning.
    pub spe_err: bool,
    pub spe_tx_at: Option<Instant>,
}

static STATE: Mutex<CriticalSectionRawMutex, RefCell<Meters>> = Mutex::new(RefCell::new(Meters {
    lp_up: false,
    avg: 0.0,
    peak: 0.0,
    swr: 1.0,
    alarm: String::new(),
    lp_rf_at: None,
    spe_up: false,
    oper: false,
    spe_tx: false,
    band: String::new(),
    out: 0.0,
    temp: 0,
    level: String::new(),
    warn: String::new(),
    spe_err: false,
    spe_tx_at: None,
}));

/// The feeds are wanted off: the dial's own push-to-talk is held (Flex
/// TRX). Everything that arrives while the mic's audio goes out costs
/// part of it, and each telemetry frame is a TCP segment to acknowledge.
/// The sockets are closed and opened again after.
pub static PAUSE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Each feed on or off (the dial menu's LP-700 / SPE amp rows). Off: the
/// feed closes and doesn't reconnect, and its part of the TX screen goes.
pub static LP_ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
pub static SPE_ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

fn lp_on() -> bool {
    LP_ON.load(core::sync::atomic::Ordering::Relaxed)
}

fn spe_on() -> bool {
    SPE_ON.load(core::sync::atomic::Ordering::Relaxed)
}

fn paused() -> bool {
    // Also while SmartLink signs in: the feeds' Wi-Fi traffic and that
    // sign-in's TLS links didn't fit in the heap together (2026-12-01).
    PAUSE.load(core::sync::atomic::Ordering::Relaxed) || crate::smartlink::busy()
}

/// Pause or resume the feeds; pausing forgets the last readings, so the
/// meter screen doesn't come up with stale numbers after.
pub fn pause(on: bool) {
    if PAUSE.swap(on, core::sync::atomic::Ordering::Relaxed) != on && on {
        STATE.lock(|s| {
            let mut m = s.borrow_mut();
            (m.avg, m.peak, m.out) = (0.0, 0.0, 0.0);
            (m.lp_rf_at, m.spe_tx_at, m.spe_tx) = (None, None, false);
        });
    }
}

fn update(f: impl FnOnce(&mut Meters)) {
    if paused() {
        return;
    }
    STATE.lock(|s| f(&mut s.borrow_mut()));
    radio::CHANGED.signal(());
}

pub fn snapshot() -> Meters {
    STATE.lock(|s| s.borrow().clone())
}

/// Power on the meter above this (W) counts as transmitting.
const RF_W: f32 = 2.0;
/// Without the radio's own TX state (TCI, UberSDR modes) the TX screen
/// stays this long after the last sign of transmitting: the meter's
/// readings arrive in bursts. Was 3 s; Manoj wants RX back at once.
pub const HOLD: Duration = Duration::from_millis(800);

/// Transmitting now, or within [`HOLD`]: the LP-700 sees power, or the amp
/// says TX.
pub fn transmitting(m: &Meters) -> bool {
    let recent = |t: Option<Instant>| t.is_some_and(|t| t.elapsed() < HOLD);
    m.spe_tx || recent(m.lp_rf_at) || recent(m.spe_tx_at)
}

// ---- tiny JSON field readers (flat keys; values may be quoted) ----------

fn field<'a>(j: &'a str, key: &str) -> Option<&'a str> {
    let mut pat: String<40> = String::new();
    let _ = write!(pat, "\"{key}\":");
    let at = j.find(pat.as_str())? + pat.len();
    let rest = j[at..].trim_start();
    if let Some(r) = rest.strip_prefix('"') {
        return Some(&r[..r.find('"')?]);
    }
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

fn num(j: &str, key: &str) -> Option<f32> {
    field(j, key)?.trim().parse::<f32>().ok()
}

fn put<const N: usize>(dst: &mut String<N>, s: &str) {
    dst.clear();
    for c in s.trim().chars() {
        if dst.push(if c.is_ascii() { c } else { '-' }).is_err() {
            break;
        }
    }
}

fn on_lp700(j: &str) {
    if field(j, "type") != Some("telemetry") {
        return;
    }
    let avg = num(j, "power_avg_w").unwrap_or(0.0);
    let peak = num(j, "power_peak_w").unwrap_or(0.0);
    let swr = num(j, "swr").unwrap_or(1.0);
    let tripped = field(j, "alarm_tripped") == Some("true");
    let msg = field(j, "status_message").unwrap_or("");
    update(|m| {
        m.avg = avg;
        m.peak = peak;
        m.swr = swr;
        if tripped {
            put(&mut m.alarm, if msg.is_empty() { "LP-700 ALARM" } else { msg });
        } else {
            m.alarm.clear();
        }
        if avg > RF_W || peak > RF_W {
            m.lp_rf_at = Some(Instant::now());
        }
    });
}

fn on_spe(j: &str) {
    let Some(op) = field(j, "op_status") else { return };
    let tx = field(j, "tx_status").is_some_and(|s| s.trim().eq_ignore_ascii_case("TX"));
    update(|m| {
        m.oper = op.trim().eq_ignore_ascii_case("Oper");
        m.spe_tx = tx;
        if tx {
            m.spe_tx_at = Some(Instant::now());
        }
        if let Some(b) = field(j, "band") {
            put(&mut m.band, b);
        }
        m.out = num(j, "p_out_avg").unwrap_or(0.0);
        m.temp = field(j, "pa_temp").and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        if let Some(l) = field(j, "p_level") {
            put(&mut m.level, l);
        }
        let e = field(j, "error").unwrap_or("").trim();
        let w = field(j, "warnings").unwrap_or("").trim();
        m.spe_err = !e.is_empty();
        put(&mut m.warn, spe_words(if m.spe_err { e } else { w }, m.spe_err));
    });
}

/// The SPE's warning or error in short words that fit the TX screen's bar.
/// spe-remote sends the amp manual's texts (its `WARNING_MAP` /
/// `ERROR_MAP` in `spe/protocol.py`); one of them is 27 letters, more than
/// the bar holds. Texts not listed here are shown as they come.
pub fn spe_words(t: &str, err: bool) -> &str {
    const WARN: [(&str, &str); 12] = [
        ("ALARM AMPLIFIER", "SPE alarm"),
        ("NO SELECTED ANTENNA", "SPE: no antenna"),
        ("SWR ANTENNA", "SPE: antenna SWR"),
        ("NO VALID BAND", "SPE: no valid band"),
        ("POWER LIMIT EXCEEDED", "SPE: power limit"),
        ("OVERHEATING", "SPE: overheating"),
        ("ATU NOT AVAILABLE", "SPE: no ATU"),
        ("TUNING WITH NO POWER", "SPE: tune, no power"),
        ("ATU BYPASSED", "SPE: ATU bypassed"),
        ("POWER SWITCH HELD BY REMOTE", "SPE: remote power"),
        ("COMBINER OVERHEATING", "SPE: combiner hot"),
        ("COMBINER FAULT", "SPE: combiner fault"),
    ];
    const ERR: [(&str, &str); 5] = [
        ("SWR EXCEEDING LIMITS", "SPE: SWR too high"),
        ("AMPLIFIER PROTECTION", "SPE: protection"),
        ("INPUT OVERDRIVING", "SPE: overdrive"),
        ("EXCESS OVERHEATING", "SPE: too hot"),
        ("COMBINER FAULT", "SPE: combiner fault"),
    ];
    let list: &[(&str, &str)] = if err { &ERR } else { &WARN };
    list.iter().find(|(k, _)| k.eq_ignore_ascii_case(t)).map_or(t, |&(_, v)| v)
}

// ---- a listen-only WebSocket client ------------------------------------

#[derive(Debug)]
enum End {
    Closed,
    /// The dial's push-to-talk wants the feeds off.
    Paused,
    Handshake,
    #[allow(dead_code)]
    Tcp(embassy_net::tcp::Error),
}

impl From<embassy_net::tcp::Error> for End {
    fn from(e: embassy_net::tcp::Error) -> Self {
        End::Tcp(e)
    }
}

impl From<embedded_io_async::ReadExactError<embassy_net::tcp::Error>> for End {
    fn from(e: embedded_io_async::ReadExactError<embassy_net::tcp::Error>) -> Self {
        match e {
            embedded_io_async::ReadExactError::UnexpectedEof => End::Closed,
            embedded_io_async::ReadExactError::Other(e) => End::Tcp(e),
        }
    }
}

/// Keep one server's feed going: connect, read text frames into `on_text`,
/// reconnect with a growing pause. `set_up` marks the link up / down.
async fn feed(stack: Stack<'static>, name: &str, addr: fn() -> ([u8; 4], u16), on: fn() -> bool, on_text: fn(&str), set_up: fn(bool)) -> ! {
    let mut pause = 1u64;
    loop {
        if !on() {
            set_up(false);
            while !on() {
                Timer::after(Duration::from_millis(500)).await;
            }
            pause = 1;
        }
        // Read each time: a new address on the settings page applies at the
        // next connect.
        let at = addr();
        let ip = Ipv4Address::new(at.0[0], at.0[1], at.0[2], at.0[3]);
        // No address (a site dial with the meter on but its field blank):
        // nothing to reach, so wait quietly for one to be set.
        if ip.is_unspecified() {
            set_up(false);
            Timer::after(Duration::from_secs(5)).await;
            continue;
        }
        stack.wait_config_up().await;
        while paused() {
            Timer::after(Duration::from_millis(100)).await;
        }
        // Small: frames are read as they arrive (the SPE screen frames are
        // skipped in 256-byte chunks). Core 0's stack is what .bss leaves.
        let mut rx = [0u8; 1024];
        let mut tx = [0u8; 128];
        let mut sock = TcpSocket::new(stack, &mut rx, &mut tx);
        // Heartbeats come every 2-4 s on both servers: 10 s of silence means
        // the link is dead (e.g. after a Wi-Fi drop). With 30 s, plus the
        // reconnect pause, a whole 1 kW transmission went unseen (2026-11-25).
        sock.set_timeout(Some(Duration::from_secs(10)));
        match sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), at.1)).await {
            Ok(()) => {
                log::info!("{name}: connected");
                let r = session(&mut sock, ip, at.1, on, on_text, set_up).await;
                log::warn!("{name}: feed ended: {r:?}");
                pause = 1;
            }
            Err(e) => log::warn!("{name}: connect {ip}:{} failed: {e:?}", at.1),
        }
        sock.abort();
        set_up(false);
        if paused() || !on() {
            pause = 1;
            continue;
        }
        Timer::after(Duration::from_secs(pause)).await;
        pause = (pause * 2).min(10);
    }
}

async fn session(sock: &mut TcpSocket<'_>, ip: Ipv4Address, port: u16, on: fn() -> bool, on_text: fn(&str), set_up: fn(bool)) -> Result<(), End> {
    // No Origin header: both servers refuse only a mismatched Origin.
    let mut req: String<200> = String::new();
    let _ = write!(
        req,
        "GET /ws HTTP/1.1\r\nHost: {ip}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a25vYi1kaWFsLXZ1MmNwbA==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await?;
    let mut head: Vec<u8, 512> = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        sock.read_exact(&mut b).await?;
        if head.push(b[0]).is_err() {
            return Err(End::Handshake);
        }
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        return Err(End::Handshake);
    }
    set_up(true);

    let mut payload: Vec<u8, 768> = Vec::new();
    loop {
        let mut h = [0u8; 2];
        let wait_pause = async {
            while !paused() && on() {
                Timer::after(Duration::from_millis(50)).await;
            }
        };
        match embassy_futures::select::select(sock.read_exact(&mut h), wait_pause).await {
            embassy_futures::select::Either::First(r) => r?,
            embassy_futures::select::Either::Second(()) => return Err(End::Paused),
        };
        let opcode = h[0] & 0x0F;
        let mut len = (h[1] & 0x7F) as u64;
        if len == 126 {
            let mut l = [0u8; 2];
            sock.read_exact(&mut l).await?;
            len = u16::from_be_bytes(l) as u64;
        } else if len == 127 {
            let mut l = [0u8; 8];
            sock.read_exact(&mut l).await?;
            len = u64::from_be_bytes(l);
        }
        // Servers don't mask. Keep text that fits; skip the rest (binary).
        payload.clear();
        let keep = opcode == 0x1 || opcode == 0x9;
        let mut left = len;
        let mut chunk = [0u8; 256];
        while left > 0 {
            let n = left.min(chunk.len() as u64) as usize;
            sock.read_exact(&mut chunk[..n]).await?;
            if keep {
                let room = payload.capacity() - payload.len();
                let _ = payload.extend_from_slice(&chunk[..n.min(room)]);
            }
            left -= n as u64;
        }
        match opcode {
            0x1 => {
                if len as usize <= payload.capacity()
                    && let Ok(t) = core::str::from_utf8(&payload)
                {
                    on_text(t);
                }
            }
            0x8 => return Err(End::Closed),
            0x9 => pong(sock, &payload).await?,
            _ => {}
        }
    }
}

/// Answer a ping (clients must mask; a zero mask is a valid mask).
async fn pong(sock: &mut TcpSocket<'_>, data: &[u8]) -> Result<(), End> {
    let n = data.len().min(125);
    let mut out: Vec<u8, 136> = Vec::new();
    let _ = out.extend_from_slice(&[0x8A, 0x80 | n as u8, 0, 0, 0, 0]);
    let _ = out.extend_from_slice(&data[..n]);
    sock.write_all(&out).await?;
    Ok(())
}

pub async fn run_lp700(stack: Stack<'static>) -> ! {
    let addr = || crate::shared::with_settings(|s| parse_addr(&s.lp700_host, LP700));
    feed(stack, "lp700", addr, lp_on, on_lp700, |up| update(|m| m.lp_up = up)).await
}

pub async fn run_spe(stack: Stack<'static>) -> ! {
    let addr = || crate::shared::with_settings(|s| parse_addr(&s.spe_host, SPE));
    feed(stack, "spe", addr, spe_on, on_spe, |up| update(|m| m.spe_up = up)).await
}
