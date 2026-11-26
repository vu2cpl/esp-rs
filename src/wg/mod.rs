//! A WireGuard tunnel to the shack, so Flex TRX (and Controller) work away
//! from home: the dial's own WireGuard client (2026-11-26).
//!
//! The server is the shack's **Radio VPN** on the UniFi gateway,
//! `vu2cpl.ddns.net:51821` (192.168.4.0/24; reaches the Flex .148 and the
//! dashboard only). The dial is one of its peers: its private key, its
//! tunnel address and the server's public key are set on the setup page.
//!
//! How it fits together:
//! - [`proto`]: the protocol (handshake, transport), tested on the Mac
//!   against boringtun (`tools/wgtest`).
//! - [`TunDev`]: a network interface for a second embassy-net stack. Its
//!   packets queue here; [`run`] encrypts them and sends them as UDP over
//!   the Wi-Fi stack, and puts what comes back into the queue.
//! - The Flex link opens its TCP and UDP sockets on that second stack
//!   ([`stack`]) when it goes through the tunnel (`flex.rs`).
//! - The setting `wg_mode`: Off, Auto (only when the radio cannot be
//!   reached directly: at home nothing changes) or Always.
//!
//! WireGuard needs the time: a handshake carries a timestamp that must be
//! later than the last one the server accepted from this peer, across
//! restarts too. The dial has no clock, so it asks an NTP server first.
//!
//! The private key is a secret, kept like the Wi-Fi password: never logged
//! and never shown back on the setup page.

pub mod proto;

extern crate alloc;

use core::cell::Cell;
use core::future::poll_fn;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};
use core::task::Poll;

use embassy_futures::select::{Either3, select3};
use embassy_net::{
    IpAddress, IpEndpoint, Ipv4Address, Stack,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_net_driver::{Capabilities, HardwareAddress, LinkState};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    waitqueue::AtomicWaker,
};
use embassy_time::{Duration, Instant, Timer, with_timeout};

use crate::{net, shared};

/// The tunnel's packet size (WireGuard's usual).
pub const MTU: usize = 1420;
/// Packets queued to send.
const NQ: usize = 8;
/// Packets queued in, for the tunnel stack. 8 overflowed on a phone hotspot,
/// which delivers in bursts (~30 packets after a 160 ms gap): ~15% of the
/// Flex audio was lost and RX audio dropped out (2026-11-27). In PSRAM.
const NRX: usize = 48;
/// Packets lost because the in-queue was full (for the 10 s log line).
static RX_DROPS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The radio is asked for packets that fit the tunnel (`flex.rs`).
pub const RADIO_MTU: u32 = 1380;

/// Buffers in PSRAM (main.rs places them). All-zero is a valid `WgMem`
/// apart from the packet metadata, which [`run`] writes before use.
pub struct WgMem {
    rx_q: [[u8; MTU]; NRX],
    rx_len: [u16; NRX],
    tx_q: [[u8; MTU]; NQ],
    tx_len: [u16; NQ],
    udp_rx: [u8; 16384],
    udp_tx: [u8; 6144],
    rx_meta: [PacketMetadata; 12],
    tx_meta: [PacketMetadata; 6],
    /// One datagram in or out: header, packet, padding, tag.
    pkt: [u8; proto::DATA_HEAD + MTU + 16 + proto::TAG],
}

// ------------------------------------------------------------ the queues

#[derive(Clone, Copy, Default)]
struct Q {
    rx_head: usize,
    rx_n: usize,
    tx_head: usize,
    tx_n: usize,
}

static QS: Mutex<CriticalSectionRawMutex, Cell<Q>> = Mutex::new(Cell::new(Q { rx_head: 0, rx_n: 0, tx_head: 0, tx_n: 0 }));
static MEM: AtomicPtr<WgMem> = AtomicPtr::new(core::ptr::null_mut());
/// The tunnel stack waits for a packet in / room to send.
static RX_WAKER: AtomicWaker = AtomicWaker::new();
static TX_SPACE_WAKER: AtomicWaker = AtomicWaker::new();
/// [`run`] waits for a packet to send.
static WG_WAKER: AtomicWaker = AtomicWaker::new();
static LINK_WAKER: AtomicWaker = AtomicWaker::new();
static UP: AtomicBool = AtomicBool::new(false);
/// The Flex link wants the tunnel (Auto mode, the radio not reachable
/// directly).
static WANT: AtomicBool = AtomicBool::new(false);
static TUN: Mutex<CriticalSectionRawMutex, Cell<TunStack>> = Mutex::new(Cell::new(TunStack(None)));

/// The tunnel's stack handle. Only core 0's tasks use it (the Flex link,
/// its audio, the tunnel), like the Wi-Fi stack they are given at spawn.
#[derive(Clone, Copy)]
struct TunStack(Option<Stack<'static>>);
// SAFETY: see above: it never leaves core 0's executor.
unsafe impl Send for TunStack {}

fn q() -> Q {
    QS.lock(|c| c.get())
}

fn q_set(f: impl FnOnce(&mut Q)) {
    QS.lock(|c| {
        let mut v = c.get();
        f(&mut v);
        c.set(v);
    });
}

/// Hand a packet that came through the tunnel to the tunnel stack.
fn push_rx(data: &[u8]) -> bool {
    let p = MEM.load(Ordering::Acquire);
    if p.is_null() || data.len() > MTU {
        return false;
    }
    let s = q();
    if s.rx_n == NRX {
        RX_DROPS.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let idx = (s.rx_head + s.rx_n) % NRX;
    // SAFETY: the slot is outside the queued range, so nothing reads it.
    unsafe {
        (&mut *p).rx_q[idx][..data.len()].copy_from_slice(data);
        (&mut *p).rx_len[idx] = data.len() as u16;
    }
    q_set(|s| s.rx_n += 1);
    RX_WAKER.wake();
    true
}

/// The next packet the tunnel stack wants sent, copied into `out`.
fn pop_tx(out: &mut [u8]) -> Option<usize> {
    let p = MEM.load(Ordering::Acquire);
    let s = q();
    if p.is_null() || s.tx_n == 0 {
        return None;
    }
    // SAFETY: the slot is queued and complete; only this task takes it.
    let n = unsafe {
        let n = ((&mut *p).tx_len[s.tx_head] as usize).min(MTU).min(out.len());
        out[..n].copy_from_slice(&(&mut *p).tx_q[s.tx_head][..n]);
        n
    };
    q_set(|s| {
        s.tx_head = (s.tx_head + 1) % NQ;
        s.tx_n -= 1;
    });
    TX_SPACE_WAKER.wake();
    Some(n)
}

async fn wait_tx() {
    poll_fn(|cx| {
        if q().tx_n > 0 {
            return Poll::Ready(());
        }
        WG_WAKER.register(cx.waker());
        if q().tx_n > 0 { Poll::Ready(()) } else { Poll::Pending }
    })
    .await
}

fn flush() {
    q_set(|s| *s = Q::default());
    TX_SPACE_WAKER.wake();
}

fn set_up(up: bool) {
    UP.store(up, Ordering::Relaxed);
    LINK_WAKER.wake();
}

// ------------------------------------------------------------ the interface

/// The tunnel as a network interface (IP packets, no Ethernet).
pub struct TunDev;
pub struct RxTok;
pub struct TxTok;

impl embassy_net_driver::Driver for TunDev {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok;

    fn receive(&mut self, cx: &mut core::task::Context) -> Option<(RxTok, TxTok)> {
        RX_WAKER.register(cx.waker());
        TX_SPACE_WAKER.register(cx.waker());
        let s = q();
        (s.rx_n > 0 && s.tx_n < NQ).then_some((RxTok, TxTok))
    }

    fn transmit(&mut self, cx: &mut core::task::Context) -> Option<TxTok> {
        TX_SPACE_WAKER.register(cx.waker());
        (q().tx_n < NQ).then_some(TxTok)
    }

    fn link_state(&mut self, cx: &mut core::task::Context) -> LinkState {
        LINK_WAKER.register(cx.waker());
        if UP.load(Ordering::Relaxed) { LinkState::Up } else { LinkState::Down }
    }

    fn capabilities(&self) -> Capabilities {
        let mut c = Capabilities::default();
        c.max_transmission_unit = MTU;
        c
    }

    fn hardware_address(&self) -> HardwareAddress {
        HardwareAddress::Ip
    }
}

impl embassy_net_driver::RxToken for RxTok {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, f: F) -> R {
        let p = MEM.load(Ordering::Acquire);
        let s = q();
        // SAFETY: `receive` only hands out a token while a packet is queued
        // (and MEM is set before any is); its slot is read here only.
        let r = unsafe {
            let n = (&mut *p).rx_len[s.rx_head] as usize;
            f(&mut (&mut *p).rx_q[s.rx_head][..n])
        };
        q_set(|s| {
            s.rx_head = (s.rx_head + 1) % NRX;
            s.rx_n = s.rx_n.saturating_sub(1);
        });
        r
    }
}

impl embassy_net_driver::TxToken for TxTok {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let p = MEM.load(Ordering::Acquire);
        let s = q();
        let idx = (s.tx_head + s.tx_n) % NQ;
        let len = len.min(MTU);
        // SAFETY: tokens are only handed out while a slot is free, and the
        // slot past the queued range is not read until it is queued.
        let r = unsafe {
            let r = f(&mut (&mut *p).tx_q[idx][..len]);
            (&mut *p).tx_len[idx] = len as u16;
            r
        };
        if s.tx_n < NQ {
            q_set(|s| s.tx_n += 1);
            WG_WAKER.wake();
        }
        r
    }
}

// ------------------------------------------------------------ for the Flex link

/// The tunnel's network stack (set once at start-up, main.rs).
pub fn set_stack(s: Stack<'static>) {
    TUN.lock(|c| c.set(TunStack(Some(s))));
}

pub fn stack() -> Option<Stack<'static>> {
    TUN.lock(|c| c.get().0)
}

/// The tunnel is up (handshake done, packets flowing).
pub fn up() -> bool {
    UP.load(Ordering::Relaxed)
}

/// Auto mode: the Flex link asks for the tunnel (or lets it go).
pub fn want(on: bool) {
    WANT.store(on, Ordering::Relaxed);
}

/// The setting: 0 off, 1 auto, 2 always (off while the keys are not set).
/// Kept in an atomic: reading the settings copies them, too costly for
/// every packet.
pub fn mode() -> u8 {
    MODE.load(Ordering::Relaxed)
}

static MODE: AtomicU8 = AtomicU8::new(0);

/// Read the setting again (the task does this every second; the menu after
/// a change).
pub fn refresh() {
    let st = shared::settings();
    MODE.store(if Config::of(&st).is_some() { st.wg_mode.min(2) } else { 0 }, Ordering::Relaxed);
}

/// The tunnel stack's own address, from the setting (`192.168.4.20` or
/// `192.168.4.20/32` as UniFi writes it).
pub fn address(st: &crate::settings::Settings) -> Option<Ipv4Address> {
    st.wg_addr.split('/').next()?.trim().parse().ok()
}

/// What the tunnel needs, from the settings.
struct Config {
    keys: proto::Keys,
    host: heapless::String<64>,
    port: u16,
}

impl Config {
    fn of(st: &crate::settings::Settings) -> Option<Config> {
        let private = proto::key_from_base64(&st.wg_key)?;
        let peer = proto::key_from_base64(&st.wg_peer)?;
        let psk = if st.wg_psk.trim().is_empty() { [0; 32] } else { proto::key_from_base64(&st.wg_psk)? };
        address(st)?;
        let (h, p) = st.wg_endpoint.trim().rsplit_once(':')?;
        let mut host = heapless::String::new();
        host.push_str(h).ok()?;
        Some(Config { keys: proto::Keys { private, peer, psk }, host, port: p.parse().ok()? })
    }
}

fn wanted() -> bool {
    // Only the Flex link uses the tunnel: never in the UberSDR modes.
    if crate::radio::uber_active() {
        return false;
    }
    match mode() {
        2 => true,
        1 => WANT.load(Ordering::Relaxed),
        _ => false,
    }
}

// ------------------------------------------------------------ time

/// Unix time at boot, ms (0 = not known yet).
static BOOT_UNIX_MS: Mutex<CriticalSectionRawMutex, Cell<u64>> = Mutex::new(Cell::new(0));
/// The last handshake timestamp sent (they must grow).
static LAST_TAI: Mutex<CriticalSectionRawMutex, Cell<(u64, u32)>> = Mutex::new(Cell::new((0, 0)));

/// Ask an NTP server the time (once per boot is enough).
async fn sntp(wifi: Stack<'static>) -> bool {
    if BOOT_UNIX_MS.lock(|c| c.get()) != 0 {
        return true;
    }
    for host in ["pool.ntp.org", "time.google.com", "time.cloudflare.com"] {
        let Ok(ip) = net::resolve(wifi, host).await else { continue };
        let mut rm = [PacketMetadata::EMPTY; 2];
        let mut tm = [PacketMetadata::EMPTY; 2];
        let (mut rb, mut tb) = ([0u8; 128], [0u8; 64]);
        let mut s = UdpSocket::new(wifi, &mut rm, &mut rb, &mut tm, &mut tb);
        if s.bind(0).is_err() {
            continue;
        }
        let mut req = [0u8; 48];
        req[0] = 0x23; // version 4, client
        let ep = IpEndpoint::new(IpAddress::Ipv4(ip), 123);
        if s.send_to(&req, ep).await.is_err() {
            continue;
        }
        let mut got = [0u8; 64];
        if let Ok(Ok((n, _))) = with_timeout(Duration::from_secs(3), s.recv_from(&mut got)).await
            && n >= 48
        {
            let secs = u32::from_be_bytes(got[40..44].try_into().unwrap_or_default()) as u64;
            let frac = u32::from_be_bytes(got[44..48].try_into().unwrap_or_default()) as u64;
            if secs > 2_208_988_800 + 1_700_000_000 {
                let unix_ms = (secs - 2_208_988_800) * 1000 + (frac * 1000 >> 32);
                BOOT_UNIX_MS.lock(|c| c.set(unix_ms.saturating_sub(Instant::now().as_millis())));
                log::info!("wg: time from {host}: unix {}", unix_ms / 1000);
                return true;
            }
        }
    }
    false
}

/// TAI64N now, later than any sent before.
fn tai_now() -> [u8; 12] {
    let base = BOOT_UNIX_MS.lock(|c| c.get());
    let us = base * 1000 + Instant::now().as_micros();
    let (mut secs, mut nanos) = (us / 1_000_000, (us % 1_000_000) as u32 * 1000);
    LAST_TAI.lock(|c| {
        let last = c.get();
        if (secs, nanos) <= last {
            (secs, nanos) = if last.1 < 999_999_000 { (last.0, last.1 + 1000) } else { (last.0 + 1, 0) };
        }
        c.set((secs, nanos));
    });
    proto::tai64n(secs, nanos)
}

fn random32() -> [u8; 32] {
    let rng = esp_hal::rng::Rng::new();
    let mut k = [0u8; 32];
    for c in k.chunks_mut(4) {
        c.copy_from_slice(&rng.random().to_le_bytes());
    }
    k
}

// ------------------------------------------------------------ the task

#[derive(Debug)]
enum End {
    NoConfig,
    NoTime,
    Dns,
    Socket,
    /// No answer to the handshake.
    NoAnswer,
    /// Nothing heard for too long.
    Silent,
    /// Not wanted any more (switched off, or the Flex link went direct).
    Stopped,
}

/// Keepalive when nothing was sent for this long (also keeps a phone's
/// NAT open).
const KEEPALIVE: Duration = Duration::from_secs(10);
/// WireGuard's timers: a new handshake after 2 min, keys refused after 3.
const REKEY: Duration = Duration::from_secs(120);
const REJECT: Duration = Duration::from_secs(180);
const RETRY: Duration = Duration::from_secs(5);
/// Down when nothing at all came back for this long (the server answers
/// our keepalives with its own within ~10 s).
const SILENT: Duration = Duration::from_secs(35);
/// Auto mode: how long an unused tunnel stays up.
const LINGER: Duration = Duration::from_secs(30);

pub async fn run(wifi: Stack<'static>, mem: &'static mut WgMem) -> ! {
    for m in mem.rx_meta.iter_mut().chain(mem.tx_meta.iter_mut()) {
        // SAFETY: writing a valid value over zeroed memory.
        unsafe { core::ptr::write(m, PacketMetadata::EMPTY) };
    }
    MEM.store(mem as *mut WgMem, Ordering::Release);
    let mut pause = 2u64;
    loop {
        refresh();
        while !wanted() {
            Timer::after(Duration::from_millis(500)).await;
            refresh();
        }
        wifi.wait_config_up().await;
        let began = Instant::now();
        // SAFETY: this task is the only user of the socket buffers and of
        // `pkt`; the queues are reached through MEM only.
        let m = unsafe { &mut *MEM.load(Ordering::Acquire) };
        // On the heap while it runs: kept in the task, its state (keys,
        // sessions, handshake messages) took 1.5 KB of core 0's stack.
        let r = alloc::boxed::Box::pin(tunnel(wifi, m)).await;
        set_up(false);
        flush();
        match r {
            End::Stopped => {
                log::info!("wg: tunnel closed (not needed)");
                pause = 2;
            }
            e => {
                log::warn!("wg: tunnel down: {e:?}");
                if began.elapsed() > Duration::from_secs(60) {
                    pause = 2;
                }
                Timer::after(Duration::from_secs(pause)).await;
                pause = (pause * 2).min(30);
            }
        }
    }
}

async fn tunnel(wifi: Stack<'static>, m: &mut WgMem) -> End {
    let Some(cfg) = Config::of(&shared::settings()) else { return End::NoConfig };
    if !sntp(wifi).await {
        return End::NoTime;
    }
    let Ok(ip) = net::resolve(wifi, &cfg.host).await else { return End::Dns };
    let ep = IpEndpoint::new(IpAddress::Ipv4(ip), cfg.port);
    let WgMem { udp_rx, udp_tx, rx_meta, tx_meta, pkt, .. } = m;
    let mut sock = UdpSocket::new(wifi, &mut rx_meta[..], &mut udp_rx[..], &mut tx_meta[..], &mut udp_tx[..]);
    let port = 20_000 + (esp_hal::rng::Rng::new().random() % 40_000) as u16;
    if sock.bind(port).is_err() {
        return End::Socket;
    }
    log::info!("wg: to {}:{} ({ip}) from port {port}", cfg.host, cfg.port);

    // The handshake.
    let mut cur = None;
    for attempt in 1..=6 {
        let idx = esp_hal::rng::Rng::new().random();
        let mut init = [0u8; proto::INIT_LEN];
        let p = proto::initiation(&cfg.keys, idx, random32(), tai_now(), &mut init);
        let _ = sock.send_to(&init, ep).await;
        let until = Instant::now() + RETRY;
        while Instant::now() < until {
            match with_timeout(until - Instant::now(), sock.recv_from(&mut pkt[..])).await {
                Ok(Ok((n, from))) if from.endpoint == ep => {
                    if let Some(s) = proto::response(&cfg.keys, &p, &pkt[..n]) {
                        cur = Some(s);
                        break;
                    }
                    if pkt[0] == proto::TYPE_COOKIE {
                        log::warn!("wg: server is busy (cookie), retrying");
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if cur.is_some() {
            break;
        }
        log::warn!("wg: no answer to handshake {attempt}");
        if !wanted() {
            return End::Stopped;
        }
    }
    let Some(mut cur) = cur else { return End::NoAnswer };
    let mut prev: Option<proto::Session> = None;
    let mut pending: Option<(proto::Pending, Instant)> = None;
    let mut keyed = Instant::now();
    // Confirm the session (WireGuard: the server may not send until it has
    // heard from us under the new keys).
    if let Some(n) = cur.seal(&mut pkt[..], 0) {
        let _ = sock.send_to(&pkt[..n], ep).await;
    }
    let (mut last_sent, mut last_heard, mut last_used) = (Instant::now(), Instant::now(), Instant::now());
    set_up(true);
    log::info!("wg: tunnel up");
    let (mut n_in, mut n_out, mut stat_at) = (0u32, 0u32, Instant::now());

    loop {
        match select3(sock.recv_from(&mut pkt[..]), wait_tx(), Timer::after(Duration::from_secs(1))).await {
            Either3::First(Ok((n, from))) if from.endpoint == ep => {
                let msg = &mut pkt[..n];
                match msg[0] {
                    proto::TYPE_DATA => {
                        let to = proto::receiver_of(msg);
                        let s = if to == Some(cur.local_idx) {
                            Some(&mut cur)
                        } else {
                            prev.as_mut().filter(|p| to == Some(p.local_idx))
                        };
                        if let Some(len) = s.and_then(|s| s.open(msg)) {
                            last_heard = Instant::now();
                            if len >= 20 {
                                let body = &msg[proto::DATA_HEAD..proto::DATA_HEAD + len];
                                // The IP header's length (the rest is padding).
                                let total = if body[0] >> 4 == 4 { u16::from_be_bytes([body[2], body[3]]) as usize } else { 0 };
                                if (20..=len).contains(&total) {
                                    push_rx(&body[..total]);
                                    n_in += 1;
                                    last_used = Instant::now();
                                }
                            }
                        }
                    }
                    proto::TYPE_RESP => {
                        if let Some((p, _)) = &pending
                            && let Some(s) = proto::response(&cfg.keys, p, msg)
                        {
                            prev = Some(core::mem::replace(&mut cur, s));
                            pending = None;
                            keyed = Instant::now();
                            last_heard = Instant::now();
                            if let Some(n) = cur.seal(&mut pkt[..], 0) {
                                let _ = sock.send_to(&pkt[..n], ep).await;
                                last_sent = Instant::now();
                            }
                        }
                    }
                    proto::TYPE_COOKIE => log::warn!("wg: server is busy (cookie)"),
                    _ => {}
                }
            }
            Either3::First(_) => {}
            Either3::Second(()) => {
                if let Some(n) = pop_tx(&mut pkt[proto::DATA_HEAD..proto::DATA_HEAD + MTU])
                    && let Some(len) = cur.seal(&mut pkt[..], n)
                {
                    if sock.send_to(&pkt[..len], ep).await.is_ok() {
                        n_out += 1;
                    }
                    last_sent = Instant::now();
                    last_used = Instant::now();
                }
            }
            Either3::Third(()) => refresh(),
        }

        // The timers (checked after every event; cheap).
        let now = Instant::now();
        if now - last_sent >= KEEPALIVE
            && let Some(n) = cur.seal(&mut pkt[..], 0)
        {
            let _ = sock.send_to(&pkt[..n], ep).await;
            last_sent = now;
        }
        let resend = pending.as_ref().is_some_and(|(_, at)| now - *at >= RETRY);
        if (now - keyed >= REKEY && pending.is_none()) || resend {
            let idx = esp_hal::rng::Rng::new().random();
            let mut init = [0u8; proto::INIT_LEN];
            let p = proto::initiation(&cfg.keys, idx, random32(), tai_now(), &mut init);
            let _ = sock.send_to(&init, ep).await;
            pending = Some((p, now));
        }
        if now - keyed >= REJECT {
            return End::NoAnswer;
        }
        if now - last_heard >= SILENT {
            return End::Silent;
        }
        if mode() == 0 || crate::radio::uber_active() || (mode() == 1 && !WANT.load(Ordering::Relaxed) && now - last_used >= LINGER) {
            return End::Stopped;
        }
        if now - stat_at >= Duration::from_secs(10) {
            let drops = RX_DROPS.swap(0, Ordering::Relaxed);
            log::info!("wg: {n_in} packets in ({drops} lost, queue full), {n_out} out in 10 s");
            (n_in, n_out, stat_at) = (0, 0, now);
        }
    }
}
