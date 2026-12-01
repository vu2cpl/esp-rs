//! Flex 6000 link: the SmartSDR TCP API on port 4992, straight to the radio,
//! through the WireGuard tunnel (`crate::wg`), or over FlexRadio SmartLink
//! (`crate::smartlink`: the same API inside TLS 1.2 on the radio's public
//! port, `crate::tls12`).
//!
//! Protocol (line oriented, `\n`):
//! - radio -> us: `V<version>`, `H<our handle>`, `S<handle>|<status>`,
//!   `R<seq>|<hex code>|<text>`, `M...` messages;
//! - us -> radio: `C<seq>|<command>`.
//!
//! We subscribe to slices (and clients, for the optional bind), ask for a
//! snapshot with `slice list` because a subscription only sends changes, and
//! act on the slice the GUI client has active. Approach and gotchas follow
//! esp32-vukeyer's Flex client, which runs against Manoj's 6600.

use core::fmt::Write as _;

extern crate alloc;
use alloc::boxed::Box;

use embassy_futures::select::{Either, Either3, select, select3};
use embassy_net::{
    IpAddress, IpEndpoint, Ipv4Address, Stack,
    tcp::TcpSocket,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::Write;
use heapless::String;

use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

use super::{CMDS, Cmd, Link, Mode, kv, mhz_str_to_hz, update};
use crate::settings::Settings;

const API_PORT: u16 = 4992;
/// Discovery broadcasts: VITA-49 on 4991 (firmware after v1.1.3), the older
/// format on 4992. We listen on both.
const DISCOVERY_PORTS: [u16; 2] = [4991, 4992];

/// TRX mode: the dial is a GUI client of its own (its own slice, the
/// radio's audio, later PTT), not a helper to AetherSDR's slice.
pub static TRX: AtomicBool = AtomicBool::new(false);
/// The radio's address while a session is up (0 = none), for the audio task.
pub static RADIO_IP: AtomicU32 = AtomicU32::new(0);
/// Our remote_audio_rx stream (0 = none).
pub static RX_STREAM: AtomicU32 = AtomicU32::new(0);
/// Our remote_audio_tx stream (Opus; 0 = none): the mic's audio goes out on it.
pub static TX_STREAM: AtomicU32 = AtomicU32::new(0);
/// Push-to-talk is held (the UI sets it, TRX mode only). The link keys the
/// radio while it is set, and clears it itself on its time-out.
pub static PTT: AtomicBool = AtomicBool::new(false);
/// We have keyed the radio (`xmit 1` sent, not yet `xmit 0`).
pub static KEYED: AtomicBool = AtomicBool::new(false);
/// The radio says it is transmitting (interlock state).
pub static ON_AIR: AtomicBool = AtomicBool::new(false);
/// The radio has told this session its TX state (an `interlock state=`
/// line): from then on [`ON_AIR`] is the truth, and the TX screen follows
/// it alone, without the meters' hold (Manoj 2026-12-01: "the moment we
/// stop tx, is it not supposed to go back to rx?").
pub static TX_KNOWN: AtomicBool = AtomicBool::new(false);
/// The link's own limit on one transmission, a little over the UI's 180 s
/// (60 s until 2026-11-26; Manoj asked for 180).
/// Where our own slice (Flex TRX) last was: Hz (0 = not known) and the
/// mode's place in `Mode::ALL`.
static LAST_HZ: AtomicU32 = AtomicU32::new(0);
static LAST_MODE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
const PTT_MAX: Duration = Duration::from_secs(185);
/// Where the radio sends our streams (VITA-49 over UDP).
/// The UDP port the radio sends our streams to: a different one each
/// boot (4993..5992, from the clock at first use). After a restart the
/// radio still holds the old session for a while, and with a fixed port
/// it refused `client udpport` ("Port/IP pair already in use") and sent
/// the new session nothing: no audio, no panadapter (2026-11-26).
pub fn udp_port() -> u16 {
    static PORT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
    let p = PORT.load(Ordering::Relaxed);
    if p != 0 {
        return p;
    }
    let p = 4993 + (Instant::now().as_micros() % 1000) as u16;
    PORT.store(p, Ordering::Relaxed);
    p
}
/// The dial's client id: the radio keeps this client's slice and settings
/// under it between sessions. The last 12 digits are this chip's MAC, so
/// every dial has its own id: two dials with one id made the radio drop
/// whichever had connected first (`duplicate_client_id`).
fn client_id() -> String<36> {
    let mac = esp_hal::efuse::base_mac_address();
    let mut s = String::new();
    let _ = s.push_str("6b6e6f62-6469-616c-2d76-");
    for b in mac.as_bytes() {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[derive(Clone, Copy, Default)]
struct Slice {
    /// A status line for it has come in this session.
    seen: bool,
    /// Belongs to our own GUI client (TRX mode).
    mine: bool,
    /// The client that owns it (0 = not known).
    owner: u32,
    in_use: bool,
    active: bool,
    freq_hz: u32,
    mode: Option<Mode>,
    audio_level: u8,
}

const MAX_SLICES: usize = 8;

/// The link's big buffers, in PSRAM (main.rs places them): in the task
/// they came off core 0's stack (what .bss leaves over).
pub struct LinkMem {
    pub rx: [u8; 4096],
    /// One status line: 1,610 characters for a slice on the 6600.
    pub line: String<4096>,
    /// SmartLink: the sign-in and server links' buffers, and the radio
    /// link's TLS 1.2 records (a whole incoming one, an outgoing one, the
    /// handshake's messages).
    pub sl: crate::smartlink::SlMem,
    pub trd: [u8; crate::tls12::MAX_RECORD],
    pub twr: [u8; 1024],
    pub tscr: [u8; 1024],
}

/// The ways to the radio, tried in this order when set to Auto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Path {
    Direct,
    Vpn,
    Smart,
}

/// The paths the settings allow, in the order tried: direct (unless the
/// VPN is Always), the VPN (Auto or Always), SmartLink (Auto). SmartLink on
/// Always is the only one.
fn paths(wg: u8, sl: u8) -> heapless::Vec<Path, 3> {
    let mut v = heapless::Vec::new();
    if sl == 2 {
        let _ = v.push(Path::Smart);
        return v;
    }
    if wg != 2 {
        let _ = v.push(Path::Direct);
    }
    if wg >= 1 {
        let _ = v.push(Path::Vpn);
    }
    if sl == 1 {
        let _ = v.push(Path::Smart);
    }
    v
}

/// The path after `p` (it failed), among those allowed now.
fn after(p: Path, wg: u8, sl: u8) -> Path {
    let v = paths(wg, sl);
    match v.iter().position(|x| *x == p) {
        Some(i) => v[(i + 1) % v.len()],
        None => v[0],
    }
}

/// The session's link to the radio: plain TCP, or TLS 1.2 (SmartLink).
enum Rx<'a, 'b> {
    Plain(embassy_net::tcp::TcpReader<'a>),
    Tls(embassy_net::tcp::TcpReader<'a>, crate::tls12::Reader<'b>),
}

impl Rx<'_, '_> {
    /// Safe to drop part-way (the session reads in a `select`).
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, End> {
        match self {
            Rx::Plain(r) => Ok(r.read(buf).await?),
            Rx::Tls(r, t) => t.read(r, buf).await.map_err(|e| {
                log::warn!("flex: TLS read: {e:?}");
                End::Closed
            }),
        }
    }
}

enum Tx<'a, 'b> {
    Plain(embassy_net::tcp::TcpWriter<'a>),
    Tls(embassy_net::tcp::TcpWriter<'a>, crate::tls12::Writer<'b>),
}

impl Tx<'_, '_> {
    async fn write_all(&mut self, data: &[u8]) -> Result<(), End> {
        match self {
            Tx::Plain(w) => Ok(w.write_all(data).await?),
            Tx::Tls(w, t) => t.write_all(w, data).await.map_err(|e| {
                log::warn!("flex: TLS write: {e:?}");
                End::Closed
            }),
        }
    }
}

/// The session runs over SmartLink (the radio's public address).
pub static VIA_WAN: AtomicBool = AtomicBool::new(false);
/// Where the radio takes our UDP streams (0 = its LAN port 4991); over
/// SmartLink, its public UDP port.
pub static RADIO_UDP: AtomicU16 = AtomicU16::new(0);
/// The radio's TX meters FWDPWR (dBm) and SWR: their ids in this session
/// (0 = not known). [`flexaudio`](super::flexaudio) decodes them from the
/// meter packets (class 0x8002) for the TX screen when there is no LP-700
/// or SPE (Flex TRX only: Controller has no UDP stream).
pub static METER_FWD: AtomicU16 = AtomicU16::new(0);
pub static METER_SWR: AtomicU16 = AtomicU16::new(0);
/// Our client handle this session (0 = none), for `client udp_register`.
pub static HANDLE: AtomicU32 = AtomicU32::new(0);

/// The link goes through the WireGuard tunnel (`crate::wg`) now: the
/// audio socket follows it (`flexaudio.rs`).
pub static VIA_TUN: AtomicBool = AtomicBool::new(false);

/// The dial is on a Flex other than the one on the LAN (another radio of
/// the SmartLink account): the shack's LP-700 and SPE aren't on it.
pub fn other_radio() -> bool {
    matches!(super::mode_now(), 0 | 3) && VIA_WAN.load(Ordering::Relaxed) && !crate::smartlink::current_is_lan()
}

pub async fn run(stack: Stack<'static>, st: &'static Settings, mem: &'static mut LinkMem) -> ! {
    let LinkMem { rx, line, sl, trd, twr, tscr } = mem;
    // The path to try next (Auto: the next one after a failure).
    let mut want = Path::Direct;
    loop {
        // Idle in the UberSDR modes: nothing uses the radio there, and with
        // the VPN on "Always" the tunnel's heap and the link's TLS-sized
        // buffers left the UberSDR receiver too little heap for its TLS
        // connections (out of memory, frozen dial, 2026-11-27).
        if crate::radio::uber_active() {
            crate::wg::want(false);
            while crate::radio::uber_active() {
                Timer::after(Duration::from_millis(500)).await;
            }
        }
        // Disconnected from the menu: stay off the radio until a knob
        // turn or a touch (`radio::release`).
        if crate::radio::released() {
            crate::wg::want(false);
            update(|s| {
                s.link = Link::Connecting;
                s.label.clear();
                let _ = s.label.push_str("Flex: disconnected");
            });
            while crate::radio::released() {
                Timer::after(Duration::from_millis(300)).await;
            }
            continue;
        }
        // No path works before Wi-Fi has an address: trying then failed
        // the LAN at once ("NoRoute") and Auto moved on to SmartLink, even
        // for the radio at home (2026-12-01).
        stack.wait_config_up().await;
        // Directly, through the WireGuard tunnel, or over SmartLink (settings
        // wg_mode and sl_mode: off, auto = when the others fail, always).
        let (wg, slm) = (crate::wg::mode(), crate::smartlink::mode());
        let allowed = paths(wg, slm);
        let path = if allowed.contains(&want) { want } else { allowed[0] };
        if path == Path::Smart {
            crate::wg::want(false);
            // On the heap while it runs: inline, its state sat in the task's
            // static memory and came off core 0's stack (600 B, 2026-12-01).
            // Room for this future (~3.3 KB) and the TLS link's start, with
            // some left for Wi-Fi; else fail and try again later.
            let r = if crate::smartlink::heap_room(10 * 1024, Duration::from_secs(5)).await {
                Box::pin(smart(stack, st, sl, rx, trd, twr, tscr, line)).await
            } else {
                Err("SmartLink: low memory")
            };
            if let Err(why) = r {
                log::warn!("flex: SmartLink: {why}");
                update(|s| {
                    s.link = Link::Connecting;
                    s.label.clear();
                    let _ = s.label.push_str(why);
                });
                want = after(path, wg, slm);
                Timer::after(Duration::from_secs(if want == Path::Smart { 10 } else { 3 })).await;
            } else {
                update(|s| s.link = Link::Connecting);
                Timer::after(Duration::from_secs(3)).await;
            }
            continue;
        }
        update(|s| {
            s.link = Link::Connecting;
            s.label.clear();
            let _ = s.label.push_str("Flex: finding radio");
        });
        let ip = match st.flex_host.parse::<Ipv4Address>() {
            Ok(ip) => ip,
            Err(_) => match embassy_time::with_timeout(Duration::from_secs(20), discover(stack)).await {
                Ok(ip) => ip,
                Err(_) => {
                    // Discovery is a broadcast: it never crosses VLANs or
                    // subnets. Say so instead of searching silently forever.
                    update(|s| {
                        s.label.clear();
                        let _ = s.label.push_str("Flex: set radio IP");
                    });
                    // SmartLink needs no address: try it if it is allowed.
                    if allowed.contains(&Path::Smart) {
                        want = Path::Smart;
                        continue;
                    }
                    discover(stack).await
                }
            },
        };
        let via_tun = path == Path::Vpn;
        let net = if via_tun {
            crate::wg::want(true);
            update(|s| {
                s.label.clear();
                let _ = s.label.push_str("Flex: VPN starting");
            });
            let t0 = embassy_time::Instant::now();
            while !crate::wg::up() && t0.elapsed() < Duration::from_secs(30) {
                Timer::after(Duration::from_millis(200)).await;
            }
            match crate::wg::stack() {
                Some(s) if crate::wg::up() => s,
                _ => {
                    log::warn!("flex: the VPN tunnel did not come up");
                    // Auto: the next way next time.
                    want = after(path, wg, slm);
                    update(|s| {
                        s.label.clear();
                        let _ = s.label.push_str("Flex: VPN not up");
                    });
                    Timer::after(Duration::from_secs(3)).await;
                    continue;
                }
            }
        } else {
            crate::wg::want(false);
            stack
        };
        VIA_TUN.store(via_tun, Ordering::Relaxed);
        log::info!("flex: connecting to {ip}:{API_PORT}{}", if via_tun { " through the VPN" } else { "" });
        update(|s| {
            s.label.clear();
            let _ = write!(s.label, "Flex {}{ip}", if via_tun { "VPN " } else { "" });
        });

        let mut tx = [0u8; 512];
        let mut sock = TcpSocket::new(net, &mut rx[..], &mut tx);
        sock.set_timeout(Some(Duration::from_secs(60)));
        sock.set_keep_alive(Some(Duration::from_secs(15)));
        // Away from home a direct attempt goes nowhere: give up on it soon.
        let wait = if via_tun { 15 } else { 6 };
        let conn = match embassy_time::with_timeout(Duration::from_secs(wait), sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), API_PORT))).await {
            Ok(r) => r,
            Err(_) => Err(embassy_net::tcp::ConnectError::TimedOut),
        };
        match conn {
            Ok(()) => {
                RADIO_IP.store(u32::from_be_bytes(ip.octets()), Ordering::Relaxed);
                RADIO_UDP.store(0, Ordering::Relaxed);
                let (r, w) = sock.split();
                let r = session(&mut Rx::Plain(r), &mut Tx::Plain(w), &st, line).await;
                ended();
                log::warn!("flex: session ended: {r:?}");
            }
            Err(e) => {
                log::warn!("flex: connect failed: {e:?}");
                // Auto: the next way next time.
                want = after(path, wg, slm);
            }
        }
        sock.abort();
        update(|s| s.link = Link::Connecting);
        Timer::after(Duration::from_secs(3)).await;
    }
}

/// A session is over: nothing of it stays in the shared state. (The radio
/// unkeys a client that disconnects.)
fn ended() {
    RADIO_IP.store(0, Ordering::Relaxed);
    RADIO_UDP.store(0, Ordering::Relaxed);
    HANDLE.store(0, Ordering::Relaxed);
    VIA_WAN.store(false, Ordering::Relaxed);
    RX_STREAM.store(0, Ordering::Relaxed);
    TX_STREAM.store(0, Ordering::Relaxed);
    PTT.store(false, Ordering::Relaxed);
    KEYED.store(false, Ordering::Relaxed);
    ON_AIR.store(false, Ordering::Relaxed);
    TX_KNOWN.store(false, Ordering::Relaxed);
}

/// One SmartLink session: sign in, have the server announce us, then the
/// API in TLS 1.2 on the radio's public port. Err = it never came up (the
/// label's text); Ok = a session ran and ended.
#[allow(clippy::too_many_arguments)]
async fn smart(
    stack: Stack<'static>,
    st: &Settings,
    sl: &mut crate::smartlink::SlMem,
    rx: &mut [u8; 4096],
    trd: &mut [u8; crate::tls12::MAX_RECORD],
    twr: &mut [u8; 1024],
    tscr: &mut [u8; 1024],
    line: &mut String<4096>,
) -> Result<(), &'static str> {
    update(|s| {
        s.link = Link::Connecting;
        s.label.clear();
        let _ = s.label.push_str("Flex: SmartLink");
    });
    VIA_TUN.store(false, Ordering::Relaxed);
    let asked: String<24> = crate::shared::with_settings(|s| s.sl_radio.clone());
    let radio = match embassy_time::with_timeout(Duration::from_secs(45), Box::pin(crate::smartlink::connect(stack, sl, udp_port()))).await {
        Ok(r) => r?,
        Err(_) => {
            // Dropped part-way: let the next sign-in go ahead.
            crate::smartlink::done();
            return Err("SmartLink: timed out");
        }
    };
    let ip = radio.ip;
    log::info!("flex: SmartLink to {} at {ip}:{}", radio.name.as_str(), radio.tls_port);
    update(|s| {
        s.label.clear();
        let _ = write!(s.label, "Flex SL {}", radio.name.as_str());
    });
    let mut tx = [0u8; 1024];
    let mut sock = TcpSocket::new(stack, &mut rx[..], &mut tx);
    sock.set_timeout(Some(Duration::from_secs(60)));
    sock.set_keep_alive(Some(Duration::from_secs(15)));
    let r = embassy_time::with_timeout(Duration::from_secs(15), sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), radio.tls_port))).await;
    if !matches!(r, Ok(Ok(()))) {
        sock.abort();
        return Err("SmartLink: radio unreachable");
    }
    let t0 = Instant::now();
    let hs = embassy_time::with_timeout(
        Duration::from_secs(20),
        Box::pin(crate::tls12::connect(&mut sock, &mut crate::net::HwRng, "", &mut trd[..], &mut twr[..], &mut tscr[..])),
    )
    .await;
    let (rd, wr, info) = match hs {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            log::warn!("flex: SmartLink TLS: {e:?}");
            sock.abort();
            return Err("SmartLink: TLS failed");
        }
        Err(_) => {
            sock.abort();
            return Err("SmartLink: TLS timed out");
        }
    };
    log::info!(
        "flex: SmartLink TLS 1.2 up in {} ms ({:?}, group {}), heap free {} B",
        t0.elapsed().as_millis(),
        info.suite,
        info.group,
        esp_alloc::HEAP.free()
    );
    RADIO_IP.store(u32::from_be_bytes(ip.octets()), Ordering::Relaxed);
    RADIO_UDP.store(radio.udp_port, Ordering::Relaxed);
    VIA_WAN.store(true, Ordering::Relaxed);
    crate::smartlink::set_current(&asked);
    let (r, w) = sock.split();
    let (mut r, mut w) = (Rx::Tls(r, rd), Tx::Tls(w, wr));
    let mut v: String<160> = String::new();
    // A numbered command like any other: sent bare, the radio sends its
    // version and our handle but refuses every command after it (0x50000021)
    // and drops a GUI client (2026-12-01). FlexLib and rx-hub number it.
    let _ = write!(v, "C0|wan validate handle={}\n", radio.handle.as_str());
    let res = match w.write_all(v.as_bytes()).await {
        Ok(()) => session(&mut r, &mut w, st, line).await,
        Err(e) => Err(e),
    };
    ended();
    crate::smartlink::set_current("");
    log::warn!("flex: SmartLink session ended: {res:?}");
    drop((r, w));
    sock.abort();
    Ok(())
}

/// Wait for a radio's discovery broadcast and take its `ip=`.
async fn discover(stack: Stack<'static>) -> Ipv4Address {
    let mut m1 = [PacketMetadata::EMPTY; 2];
    let mut m2 = [PacketMetadata::EMPTY; 2];
    let mut m3 = [PacketMetadata::EMPTY; 2];
    let mut m4 = [PacketMetadata::EMPTY; 2];
    let mut b1 = [0u8; 1024];
    let mut b2 = [0u8; 16];
    let mut b3 = [0u8; 1024];
    let mut b4 = [0u8; 16];
    let mut a = UdpSocket::new(stack, &mut m1, &mut b1, &mut m2, &mut b2);
    let mut b = UdpSocket::new(stack, &mut m3, &mut b3, &mut m4, &mut b4);
    a.bind(DISCOVERY_PORTS[0]).expect("bind 4991");
    b.bind(DISCOVERY_PORTS[1]).expect("bind 4992");
    let mut pa = [0u8; 1024];
    let mut pb = [0u8; 1024];
    loop {
        let (buf, n) = match select(a.recv_from(&mut pa), b.recv_from(&mut pb)).await {
            Either::First(Ok((n, _))) => (&pa[..], n),
            Either::Second(Ok((n, _))) => (&pb[..], n),
            _ => continue,
        };
        if let Some(ip) = find_ip(&buf[..n]) {
            log::info!("flex: discovered radio at {ip}");
            return ip;
        }
    }
}

/// The discovery payload is ASCII `key=value` pairs (after a binary VITA
/// header on new firmware). Find ` ip=a.b.c.d`.
fn find_ip(p: &[u8]) -> Option<Ipv4Address> {
    let i = p.windows(3).position(|w| w == b"ip=")?;
    if i > 0 && p[i - 1].is_ascii_alphanumeric() {
        // e.g. "public_ip=": keep looking after it.
        return find_ip(&p[i + 3..]);
    }
    let rest = &p[i + 3..];
    let end = rest.iter().position(|c| !(c.is_ascii_digit() || *c == b'.')).unwrap_or(rest.len());
    core::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

#[derive(Debug)]
enum End {
    Closed,
    /// Controller <-> TRX: reconnect as the other kind of client.
    Mode,
    Tcp(#[allow(dead_code)] embassy_net::tcp::Error),
}

impl From<embassy_net::tcp::Error> for End {
    fn from(e: embassy_net::tcp::Error) -> Self {
        End::Tcp(e)
    }
}

struct Conn {
    seq: u32,
    slices: [Slice; MAX_SLICES],
    subscribed: bool,
    bound: bool,
    /// TRX mode for this session, and our handle.
    trx: bool,
    handle: u32,
    /// Sequence numbers of commands whose replies we need.
    seq_audio: u32,
    seq_tx: u32,
    /// `client udpport`: its sequence number, and whether it must be sent
    /// again (the radio refused it).
    seq_udp: u32,
    udp_again: bool,
    seq_slices: u32,
    /// The reply to `slice list`: the indices in use (bit n = slice n).
    listed: Option<u8>,
    asked_pan: bool,
    /// The radio's mic input: `transmit mic_selection=` as last reported.
    mic: Option<String<8>>,
    /// We switched it to PC (our Opus `remote_audio_tx`) for this
    /// transmission: the input to put back after.
    mic_was: Option<String<8>>,
    keyed: Option<Instant>,
    /// `stream create type=remote_audio_tx` sent, reply not yet in.
    tx_asked: bool,
    /// `stream create type=remote_audio_rx` sent, reply not yet in.
    rx_asked: bool,
    /// Our new slice has been put back on the last frequency (and when).
    restored: bool,
    restore_at: Option<Instant>,
    /// Our waterfall has been slowed to nothing (see `handle_line`).
    wf_slowed: bool,
    /// Every waterfall seen and its client (for the orphan sweep).
    wfs: [(u32, u32); 6],
    /// `slice create` sent for a session that came up without a slice.
    slice_asked: bool,
    /// Our panadapter (0 = not seen yet), whether it has been sized for the
    /// dial, the centre last asked for and when.
    pan_id: u32,
    pan_sized: bool,
    /// The panadapter's frame rate as last set (8, or 2 while the audio
    /// drops out: `audio::pressure`).
    pan_fps: u8,
    pan_want: u32,
    /// The span last asked for (Hz).
    pan_want_bw: u32,
    pan_sent: Instant,
    /// Handles of the GUI clients connected now.
    clients: [u32; 6],
    /// Orphan slices have been looked for (once a session).
    swept: bool,
    /// The meter list was read and narrowed to FWDPWR and SWR.
    meters_narrowed: bool,
}

async fn send(w: &mut Tx<'_, '_>, seq: &mut u32, cmd: &str) -> Result<(), End> {
    let mut line: String<128> = String::new();
    let _ = write!(line, "C{}|{}\n", *seq, cmd);
    *seq = seq.wrapping_add(1);
    log::debug!("flex > {}", line.trim_end());
    w.write_all(line.as_bytes()).await?;
    Ok(())
}

/// Put the radio's mic input back if a transmission switched it to PC.
async fn restore_mic(w: &mut Tx<'_, '_>, c: &mut Conn) -> Result<(), End> {
    if let Some(m) = c.mic_was.take() {
        let mut cmd: String<24> = String::new();
        let _ = write!(cmd, "mic input {m}");
        send(w, &mut c.seq, &cmd).await?;
    }
    Ok(())
}

async fn session(r: &mut Rx<'_, '_>, w: &mut Tx<'_, '_>, st: &Settings, line: &mut String<4096>) -> Result<(), End> {
    let trx = TRX.load(Ordering::Relaxed);
    let mut c = Conn {
        seq: 1,
        slices: [Slice::default(); MAX_SLICES],
        subscribed: false,
        bound: false,
        trx,
        handle: 0,
        seq_audio: 0,
        seq_tx: 0,
        seq_udp: 0,
        udp_again: false,
        seq_slices: 0,
        listed: None,
        asked_pan: false,
        mic: None,
        mic_was: None,
        keyed: None,
        tx_asked: false,
        rx_asked: false,
        restored: false,
        restore_at: None,
        wf_slowed: false,
        wfs: [(0, 0); 6],
        slice_asked: false,
        pan_id: 0,
        pan_sized: false,
        pan_fps: 8,
        pan_want: 0,
        pan_want_bw: 0,
        pan_sent: Instant::now(),
        clients: [0; 6],
        swept: false,
        meters_narrowed: false,
    };
    METER_FWD.store(0, Ordering::Relaxed);
    METER_SWR.store(0, Ordering::Relaxed);
    super::rig::reset();
    // Slice statuses are long: 1,610 characters on the 6600 (a 1 KB buffer
    // dropped every one, so the dial always said "no slice open").
    line.clear();
    let mut too_long = false;
    let mut buf = [0u8; 512];
    let mut idle = 0u32;
    // The SmartLink setting, read again once a second (it takes the
    // settings' lock).
    let (mut sl_mode, mut sl_at) = (crate::smartlink::mode(), Instant::now());

    loop {
        // The tunnel this session runs through went down.
        if VIA_TUN.load(Ordering::Relaxed) && !crate::wg::up() {
            log::warn!("flex: VPN tunnel down");
            return Err(End::Closed);
        }
        let mut sl_radio_changed = false;
        if sl_at.elapsed() >= Duration::from_secs(1) {
            (sl_mode, sl_at) = (crate::smartlink::mode(), Instant::now());
            let cur = crate::smartlink::current();
            sl_radio_changed = !cur.is_empty() && crate::shared::with_settings(|s| s.sl_radio != cur);
        }
        // Switched to "Always" on a direct session: reconnect through it.
        let wan = VIA_WAN.load(Ordering::Relaxed);
        if !VIA_TUN.load(Ordering::Relaxed) && !wan && crate::wg::mode() == 2 && sl_mode != 2 {
            log::info!("flex: VPN set to always, reconnecting through it");
            return Err(End::Closed);
        }
        // SmartLink set to Always (reconnect over it), or Off on a SmartLink
        // session (reconnect the other way).
        if (sl_mode == 2 && !wan) || (wan && sl_mode == 0) {
            log::info!("flex: SmartLink set to {}, reconnecting", if sl_mode == 2 { "always" } else { "off" });
            return Err(End::Closed);
        }
        // Another radio chosen in the menu: reconnect to it.
        if wan && sl_radio_changed {
            log::info!("flex: SmartLink radio changed, reconnecting");
            return Err(End::Closed);
        }
        // Switched to an UberSDR mode, or disconnected from the menu: leave
        // the radio alone. Our slice and streams go with the session (the
        // radio removes a GUI client's panadapter and slice when it leaves).
        if crate::radio::uber_active() || crate::radio::released() {
            if c.keyed.is_some() {
                send(w, &mut c.seq, "xmit 0").await?;
            }
            restore_mic(w, &mut c).await?;
            if trx && crate::radio::released() {
                // The radio keeps a GUI client's panafall and slice under its
                // client id after it leaves (see the orphan sweep): give them
                // back, so the slice is gone from SmartSDR / AetherSDR now.
                // The next session makes new ones (the first-session path).
                let mut cmd: String<48> = String::new();
                for id in [RX_STREAM.swap(0, Ordering::Relaxed), TX_STREAM.swap(0, Ordering::Relaxed)] {
                    if id != 0 {
                        cmd.clear();
                        let _ = write!(cmd, "stream remove 0x{id:08X}");
                        send(w, &mut c.seq, &cmd).await?;
                    }
                }
                for i in 0..MAX_SLICES {
                    if c.slices[i].in_use && c.slices[i].mine {
                        cmd.clear();
                        let _ = write!(cmd, "slice remove {i}");
                        send(w, &mut c.seq, &cmd).await?;
                    }
                }
                for k in 0..c.wfs.len() {
                    let (wid, h) = c.wfs[k];
                    if wid != 0 && h == c.handle {
                        cmd.clear();
                        let _ = write!(cmd, "display panafall remove 0x{wid:08X}");
                        send(w, &mut c.seq, &cmd).await?;
                    }
                }
                // A panafall the radio kept for us may report without our
                // handle: remove the panadapter itself too.
                if c.pan_id != 0 {
                    cmd.clear();
                    let _ = write!(cmd, "display pan remove 0x{:08X}", c.pan_id);
                    send(w, &mut c.seq, &cmd).await?;
                }
                log::info!("flex: released our slice, panafall and streams");
                // Let the radio act on them before the link closes.
                Timer::after(Duration::from_millis(400)).await;
            }
            return Err(End::Mode);
        }
        if TRX.load(Ordering::Relaxed) != trx {
            if c.keyed.is_some() {
                send(w, &mut c.seq, "xmit 0").await?;
            }
            restore_mic(w, &mut c).await?;
            // Our slice is left alone: it goes with our panadapter when
            // the session ends. (While the dial removed its panafall it had
            // to remove the slice here too; doing that with the panadapter
            // kept made the radio remember "this client has no slice", and
            // the next session got a panadapter and no audio, 2026-11-26.)
            return Err(End::Mode);
        }
        // Audio first: while it has been dropping out, the panadapter
        // slows to 2 frames a second.
        if trx && c.pan_id != 0 && c.pan_sized {
            let fps = if crate::audio::pressure() { 2 } else { 8 };
            if fps != c.pan_fps {
                c.pan_fps = fps;
                let mut cmd: String<64> = String::new();
                let _ = write!(cmd, "display pan set 0x{:08X} fps={fps}", c.pan_id);
                log::info!("flex: {cmd} (audio {})", if fps == 2 { "dropping out" } else { "steady" });
                send(w, &mut c.seq, &cmd).await?;
            }
        }
        // The panadapter stays centred on our slice, as wide as the ZOOM
        // page asks (48 kHz until then).
        // A change held back by the 100 ms spacing goes out on a short
        // tick, not the 2 s one (else the picture lags behind the tuning).
        let mut pan_later = false;
        if trx && c.pan_id != 0
            && let Some(i) = active_slice(&c.slices, true)
        {
            let f = c.slices[i].freq_hz;
            let bw = super::flexaudio::PAN_WANT_SPAN.load(Ordering::Relaxed);
            let changed = f != 0 && (f != c.pan_want || bw != c.pan_want_bw);
            if changed && c.pan_sent.elapsed() <= Duration::from_millis(100) {
                pan_later = true;
            } else if changed {
                c.pan_want = f;
                c.pan_want_bw = bw;
                c.pan_sent = Instant::now();
                let mut cmd: String<96> = String::new();
                let _ = write!(
                    cmd,
                    "display pan set 0x{:08X} center={}.{:06} bandwidth={}.{:06}",
                    c.pan_id,
                    f / 1_000_000,
                    f % 1_000_000,
                    bw / 1_000_000,
                    bw % 1_000_000
                );
                send(w, &mut c.seq, &cmd).await?;
                // The radio takes a new width without a status line saying
                // so (tested 2026-12-01: R|0, no `display pan ... bandwidth`),
                // so the picture would keep the old span: set it here.
                super::flexaudio::PAN_SPAN.store(bw, Ordering::Relaxed);
                super::flexaudio::PAN_CENTER.store(f, Ordering::Relaxed);
            }
        }
        // No receive audio while we transmit. It is 1.6 Mbit/s of silence
        // then, and while it arrives the dial's Wi-Fi gets only half the
        // mic's packets out (dry test 2026-11-26: 200 of 376 per 2 s with
        // it, 340 without; the same on b/g and b/g/n). The stream is removed
        // before `xmit 1` and made again after `xmit 0`: its audio is back
        // about 0.9 s after asking.
        let ptt = trx && c.subscribed && PTT.load(Ordering::Relaxed);
        let rx_off = ptt || c.keyed.is_some() || super::flexaudio::RX_OFF.load(Ordering::Relaxed);
        let rx_id = RX_STREAM.load(Ordering::Relaxed);
        if trx && c.subscribed {
            if rx_off && rx_id != 0 {
                let mut cmd: String<32> = String::new();
                let _ = write!(cmd, "stream remove 0x{rx_id:08X}");
                RX_STREAM.store(0, Ordering::Relaxed);
                c.rx_asked = false;
                send(w, &mut c.seq, &cmd).await?;
            } else if !rx_off && rx_id == 0 && !c.rx_asked {
                c.rx_asked = true;
                c.seq_audio = c.seq;
                send(w, &mut c.seq, "stream create type=remote_audio_rx compression=opus").await?;
            }
        }
        // Push-to-talk: key while the UI holds it, never past PTT_MAX.
        let want = trx && c.subscribed && PTT.load(Ordering::Relaxed);
        match c.keyed {
            None if want => {
                if TX_STREAM.load(Ordering::Relaxed) == 0 {
                    // Normally made when the session starts (below): asking
                    // for it here cost up to 2 s before the radio keyed.
                    // While the dial is in TRX it may hold the DAX transmit
                    // route: FT8 from the Mac wants Flex Controller mode.
                    if !c.tx_asked {
                        c.tx_asked = true;
                        c.seq_tx = c.seq;
                        send(w, &mut c.seq, "stream create type=remote_audio_tx compression=opus").await?;
                    }
                } else {
                    // SSB takes its audio from the chosen mic input: PC
                    // (our remote_audio_tx) for this transmission only.
                    if c.mic.as_deref() != Some("PC") && c.mic_was.is_none() {
                        c.mic_was = Some(c.mic.clone().unwrap_or_else(|| {
                            let mut m = String::new();
                            let _ = m.push_str("MIC");
                            m
                        }));
                        send(w, &mut c.seq, "mic input PC").await?;
                    }
                    send(w, &mut c.seq, "xmit 1").await?;
                    c.keyed = Some(Instant::now());
                    KEYED.store(true, Ordering::Relaxed);
                    log::info!("flex: PTT on");
                }
            }
            Some(t) if !want || t.elapsed() > PTT_MAX => {
                send(w, &mut c.seq, "xmit 0").await?;
                restore_mic(w, &mut c).await?;
                log::info!("flex: PTT off after {} ms{}", t.elapsed().as_millis(), if want { " (time-out)" } else { "" });
                c.keyed = None;
                KEYED.store(false, Ordering::Relaxed);
                PTT.store(false, Ordering::Relaxed);
                continue;
            }
            _ => {}
        }
        // The third arm: true = the 2 s tick, false = the ZOOM page woke us.
        let tick = async {
            let wait = if pan_later { Duration::from_millis(110) } else { Duration::from_secs(2) };
            match select(Timer::after(wait), super::flexaudio::PAN_WAKE.wait()).await {
                Either::First(()) if pan_later => false,
                Either::First(()) => true,
                Either::Second(()) => false,
            }
        };
        let ev = select3(r.read(&mut buf), CMDS.receive(), tick).await;
        match ev {
            Either3::First(res) => {
                idle = 0;
                let n = res?;
                if n == 0 {
                    return Err(End::Closed);
                }
                for &b in &buf[..n] {
                    if b == b'\n' {
                        if !too_long {
                            handle_line(line, &mut c, w, st).await?;
                        }
                        line.clear();
                        too_long = false;
                    } else if b != b'\r' && !too_long && line.push(b as char).is_err() {
                        // Still over-long: drop the whole line (not just its
                        // start) rather than mis-parse its tail.
                        log::warn!("flex: status line over {} bytes dropped", line.capacity());
                        too_long = true;
                    }
                }
            }
            Either3::Second(cmd) => {
                if matches!(cmd, Cmd::Ptt) {
                    continue; // handled at the top of the loop
                }
                let slice = active_slice(&c.slices, c.trx);
                let mut text: String<64> = String::new();
                if let Cmd::Rig(set) = cmd {
                    // The transmitter's power needs no slice.
                    if super::rig::command(set, slice.unwrap_or(0), &mut text).is_some()
                        && (slice.is_some() || matches!(set, super::rig::Set::RfPower(_) | super::rig::Set::TunePower(_)))
                    {
                        log::info!("flex: {text}");
                        send(w, &mut c.seq, &text).await?;
                    }
                    continue;
                }
                let Some(idx) = slice else {
                    log::warn!("flex: no slice in use, dropping {cmd:?}");
                    continue;
                };
                match cmd {
                    Cmd::Tune(hz) => {
                        let _ = write!(text, "slice tune {idx} {}.{:06}", hz / 1_000_000, hz % 1_000_000);
                    }
                    Cmd::Mode(m) => {
                        let _ = write!(text, "slice set {idx} mode={}", m.flex_name());
                    }
                    Cmd::Volume(v) => {
                        let _ = write!(text, "slice set {idx} audio_level={v}");
                    }
                    Cmd::Ptt | Cmd::Rig(_) => {}
                }
                send(w, &mut c.seq, &text).await?;
            }
            // A new span: back to the top, where it is sent.
            Either3::Third(false) => {}
            Either3::Third(true) => {
                // Nothing for 10 s: a cheap request proves the link is alive
                // (the TCP timeout then catches a dead radio). The 2 s tick
                // also notices a Controller <-> TRX change (loop top).
                idle += 1;
                if c.udp_again {
                    c.udp_again = false;
                    let mut cmd: String<32> = String::new();
                    let _ = write!(cmd, "client udpport {}", udp_port());
                    c.seq_udp = c.seq;
                    send(w, &mut c.seq, &cmd).await?;
                }
                // (Only once the radio has reported every slice: run before
                // that, on a slow start, it found nothing and never ran
                // again, 2026-12-01.)
                if c.trx && c.subscribed && !c.swept && slices_known(&c) {
                    // Once, when the statuses have settled: slices whose
                    // owner is no longer connected are ours from a session
                    // that ended without the clean-up above (power off, a
                    // flash). Nobody can use them; they only fill slots.
                    c.swept = true;
                    for i in 0..MAX_SLICES {
                        let sl = c.slices[i];
                        if sl.in_use && !sl.mine && sl.owner != 0 && !c.clients.contains(&sl.owner) {
                            log::warn!("flex: removing orphan slice {i} (owner {:08X} gone)", sl.owner);
                            let mut cmd: String<24> = String::new();
                            let _ = write!(cmd, "slice remove {i}");
                            send(w, &mut c.seq, &cmd).await?;
                        }
                    }
                }
                if c.trx && c.subscribed && idle >= 2 {
                    // Panafalls of clients that are gone (a dial that was
                    // reset leaves its session, and its panadapter, on the
                    // radio: after a few resets all four were taken).
                    for k in 0..c.wfs.len() {
                        let (wid, h) = c.wfs[k];
                        if wid != 0 && h != 0 && h != c.handle && !c.clients.contains(&h) {
                            log::warn!("flex: removing orphan panafall {wid:08X} (owner {h:08X} gone)");
                            let mut cmd: String<48> = String::new();
                            let _ = write!(cmd, "display panafall remove 0x{wid:08X}");
                            c.wfs[k] = (0, 0);
                            send(w, &mut c.seq, &cmd).await?;
                        }
                    }
                    // A session without a slice: with a panadapter, make
                    // one on it; without, ask for a panafall (a slice comes
                    // with it).
                    // The dial uses one slice. Extra ones its client holds
                    // (a new session gets the old session's back, and a slow
                    // link once made it create more: all four were taken,
                    // 2026-12-01) are removed; the active one is kept.
                    // Never another client's.
                    let known = slices_known(&c);
                    if known && let Some(keep) = active_slice(&c.slices, true) {
                        for i in 0..MAX_SLICES {
                            if i != keep && c.slices[i].in_use && c.slices[i].mine {
                                log::info!("flex: removing our extra slice {i}");
                                c.slices[i].in_use = false;
                                let mut cmd: String<24> = String::new();
                                let _ = write!(cmd, "slice remove {i}");
                                send(w, &mut c.seq, &cmd).await?;
                            }
                        }
                    }
                    // A new slice only once the radio has said which slices
                    // exist and whose they are.
                    if known && active_slice(&c.slices, true).is_none() && !c.slice_asked {
                        c.slice_asked = true;
                        if c.pan_id != 0 {
                            let hz = match LAST_HZ.load(Ordering::Relaxed) {
                                0 => 14_200_000,
                                hz => hz,
                            };
                            let mut cmd: String<64> = String::new();
                            let _ = write!(cmd, "slice create pan=0x{:08X} freq={}.{:06}", c.pan_id, hz / 1_000_000, hz % 1_000_000);
                            log::info!("flex: no slice of our own: {cmd}");
                            send(w, &mut c.seq, &cmd).await?;
                        } else if !c.asked_pan {
                            c.asked_pan = true;
                            log::info!("flex: no panadapter of our own: asking for one");
                            send(w, &mut c.seq, "display panafall create x=100 y=100").await?;
                        }
                    }
                }
                if c.subscribed && idle >= 5 {
                    idle = 0;
                    send(w, &mut c.seq, "ping").await?;
                }
            }
        }
    }
}

async fn handle_line(
    line: &str,
    c: &mut Conn,
    w: &mut Tx<'_, '_>,
    st: &Settings,
) -> Result<(), End> {
    let Some(kind) = line.chars().next() else { return Ok(()) };
    match kind {
        'V' => log::info!("flex: radio API {}", &line[1..]),
        'H' => {
            log::info!("flex: our handle {}", &line[1..]);
            c.handle = u32::from_str_radix(line[1..].trim(), 16).unwrap_or(0);
            HANDLE.store(c.handle, Ordering::Relaxed);
            if !c.subscribed {
                if c.trx {
                    // Our own GUI client: the radio gives it a panadapter
                    // and a slice, and only a GUI client may have the
                    // radio's audio (remote_audio_rx). No "client program":
                    // the radio rejects unknown names.
                    let mut cmd: String<64> = String::new();
                    let _ = write!(cmd, "client gui {}", client_id());
                    send(w, &mut c.seq, &cmd).await?;
                    let mut cmd: String<64> = String::new();
                    let _ = write!(cmd, "client station {}", crate::name::station());
                    send(w, &mut c.seq, &cmd).await?;
                    // Over SmartLink the radio sends to wherever our
                    // `client udp_register` packets come from (flexaudio.rs),
                    // not to a port we name.
                    if !VIA_WAN.load(Ordering::Relaxed) {
                        cmd.clear();
                        let _ = write!(cmd, "client udpport {}", udp_port());
                        c.seq_udp = c.seq;
                        send(w, &mut c.seq, &cmd).await?;
                    }
                    // Through the tunnel or the internet: packets small
                    // enough for it (the radio's waterfall packets are
                    // 1436 B at its default).
                    if VIA_TUN.load(Ordering::Relaxed) || VIA_WAN.load(Ordering::Relaxed) {
                        cmd.clear();
                        let _ = write!(cmd, "client set enforce_network_mtu=1 network_mtu={}", crate::wg::RADIO_MTU);
                        send(w, &mut c.seq, &cmd).await?;
                    }
                }
                // No "client program": SmartSDR 1.4 rejects it, and nothing
                // needs it (esp32-vukeyer).
                send(w, &mut c.seq, "sub slice all").await?;
                send(w, &mut c.seq, "sub client all").await?;
                c.seq_slices = c.seq;
                send(w, &mut c.seq, "slice list").await?;
                // TX state (interlock lines, a few per transmission) in
                // both Flex modes: the TX screen follows the radio's own
                // TX / RX.
                send(w, &mut c.seq, "sub tx all").await?;
                if c.trx {
                    send(w, &mut c.seq, "sub pan all").await?;
                    c.rx_asked = true;
                    c.seq_audio = c.seq;
                    send(w, &mut c.seq, "stream create type=remote_audio_rx compression=opus").await?;
                    // The transmit stream, ready for push-to-talk.
                    c.tx_asked = true;
                    c.seq_tx = c.seq;
                    send(w, &mut c.seq, "stream create type=remote_audio_tx compression=opus").await?;
                    // The meter list (one status line per meter, ~33 on the
                    // 6600), to find FWDPWR and SWR; narrowed to those two
                    // once both are known (`meter ` below). All 33 come ~50
                    // packets a second (6 kB/s); the two, 24 a second (<1 kB/s).
                    send(w, &mut c.seq, "sub meter all").await?;
                }
                c.subscribed = true;
                update(|s| s.link = Link::Up);
            }
        }
        'S' => {
            let Some((_, body)) = line.split_once('|') else { return Ok(()) };
            // The radio's name, on a direct or VPN session: the radio on
            // the LAN (SmartLink's Auto goes to any other radio chosen).
            if body.starts_with("radio ") && !VIA_WAN.load(Ordering::Relaxed) && let Some(n) = kv(body, "nickname") {
                crate::smartlink::set_lan(n);
            }
            if let Some(rest) = body.strip_prefix("slice ") {
                slice_status(rest, c);
                // Flex TRX: every session gets a new slice from the radio,
                // at the radio's default (14.1345 USB). Put it back where
                // the dial's own slice last was (Manoj, 2026-11-26: "why is
                // it resetting every time to 14134"); after that, remember
                // where it goes. In RAM only: lost at power-off.
                if c.trx && let Some(i) = active_slice(&c.slices, true) {
                    let sl = c.slices[i];
                    if sl.freq_hz != 0 && sl.mode.is_some() {
                        let (hz, m) = (LAST_HZ.load(Ordering::Relaxed), LAST_MODE.load(Ordering::Relaxed) as usize);
                        if !c.restored {
                            c.restored = true;
                            if hz != 0 {
                                let mut cmd: String<48> = String::new();
                                let _ = write!(cmd, "slice tune {i} {}.{:06}", hz / 1_000_000, hz % 1_000_000);
                                log::info!("flex: back to {hz} Hz");
                                send(w, &mut c.seq, &cmd).await?;
                                if let Some(mode) = Mode::ALL.get(m) {
                                    cmd.clear();
                                    let _ = write!(cmd, "slice set {i} mode={}", mode.flex_name());
                                    send(w, &mut c.seq, &cmd).await?;
                                }
                                c.restore_at = Some(Instant::now());
                            }
                        } else if c.restore_at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                            // (Not in the 2 s after the restore: the radio's
                            // statuses for the default arrive first.)
                            LAST_HZ.store(sl.freq_hz, Ordering::Relaxed);
                            if let Some(pos) = sl.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m)) {
                                LAST_MODE.store(pos as u8, Ordering::Relaxed);
                            }
                        }
                    }
                }
            } else if let Some(rest) = body.strip_prefix("display waterfall ") {
                // Our GUI client gets a panadapter and a waterfall. The
                // waterfall is 65..130 kB/s over UDP that the dial doesn't
                // show: `line_duration=1` slows it to nothing (measured
                // 2026-11-26; larger values are FASTER). Until 2026-11-26
                // the dial removed the whole panafall instead; the slice
                // then had no panadapter, outlived our client, and went
                // away with whichever client next got panadapter 0x40000000.
                let owner = kv(rest, "client_handle").and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                let mine = owner.is_some_and(|h| h == c.handle);
                // Remember whose it is (removed ones leave the list).
                if let Some(wid) = rest.split(' ').next().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
                    if rest.contains("removed") {
                        for e in c.wfs.iter_mut().filter(|e| e.0 == wid) {
                            *e = (0, 0);
                        }
                    } else if let Some(h) = owner
                        && !c.wfs.iter().any(|e| e.0 == wid)
                        && let Some(e) = c.wfs.iter_mut().find(|e| e.0 == 0)
                    {
                        *e = (wid, h);
                    }
                }
                // One panafall is ours: the first seen. The radio hands a
                // new session every panafall its client id ever left behind
                // (after a few resets the dial owned all four, each
                // streaming: 220 packets a second, 2026-11-26): the others
                // are removed.
                if c.trx && mine && !rest.contains("removed") && let Some(id) = rest.split(' ').next() {
                    let pan = kv(rest, "panadapter").and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0);
                    if c.pan_id == 0 && pan != 0 {
                        c.pan_id = pan;
                    }
                    let mut cmd: String<96> = String::new();
                    // Its size and rate, if the panadapter's own status has
                    // not done it (a panafall the radio kept for us reports
                    // without the client handle: it then streamed at its old
                    // size, ~100 packets a second).
                    if !c.pan_sized && c.pan_id != 0 {
                        c.pan_sized = true;
                        let _ = write!(
                            cmd,
                            "display pan set 0x{:08X} xpixels={} ypixels={} fps=8",
                            c.pan_id,
                            dial_view::flex_view::PAN_W,
                            dial_view::flex_view::PAN_LEVELS
                        );
                        log::info!("flex: {cmd}");
                        send(w, &mut c.seq, &cmd).await?;
                        cmd.clear();
                    }
                    if pan != 0 && pan != c.pan_id {
                        let _ = write!(cmd, "display panafall remove {id}");
                        log::warn!("flex: an extra panafall of ours: {cmd}");
                        send(w, &mut c.seq, &cmd).await?;
                    } else if !c.wf_slowed {
                        c.wf_slowed = true;
                        let _ = write!(cmd, "display panafall set {id} line_duration=1");
                        log::info!("flex: {cmd}");
                        send(w, &mut c.seq, &cmd).await?;
                    }
                }
            } else if let Some(rest) = body.strip_prefix("display pan ") {
                // Our panadapter: 360 points, 200 levels, 8 frames a second
                // (~6 kB/s), 48 kHz wide, for the picture behind the screen.
                let id = rest.split(' ').next().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0);
                let mine = kv(rest, "client_handle")
                    .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
                    .is_some_and(|h| h == c.handle);
                if c.trx && mine && id != 0 && c.pan_id == 0 {
                    c.pan_id = id;
                }
                if c.trx && id != 0 && id == c.pan_id {
                    if let Some(hz) = kv(rest, "center").and_then(mhz_str_to_hz) {
                        super::flexaudio::PAN_CENTER.store(hz, Ordering::Relaxed);
                    }
                    if let Some(hz) = kv(rest, "bandwidth").and_then(mhz_str_to_hz) {
                        super::flexaudio::PAN_SPAN.store(hz, Ordering::Relaxed);
                    }
                    if let Some(v) = kv(rest, "min_dbm").and_then(|v| v.parse::<f32>().ok()) {
                        super::flexaudio::PAN_MIN.store(v as i32, Ordering::Relaxed);
                    }
                    if let Some(v) = kv(rest, "max_dbm").and_then(|v| v.parse::<f32>().ok()) {
                        super::flexaudio::PAN_MAX.store(v as i32, Ordering::Relaxed);
                    }
                    if !c.pan_sized {
                        c.pan_sized = true;
                        let mut cmd: String<96> = String::new();
                        let _ = write!(
                            cmd,
                            "display pan set 0x{id:08X} xpixels={} ypixels={} fps=8",
                            dial_view::flex_view::PAN_W,
                            dial_view::flex_view::PAN_LEVELS
                        );
                        log::info!("flex: {cmd}");
                        send(w, &mut c.seq, &cmd).await?;
                    }
                }
            } else if let Some(rest) = body.strip_prefix("client 0x") {
                // Which GUI clients are connected (for `orphans`).
                let h = u32::from_str_radix(rest.split(' ').next().unwrap_or(""), 16).unwrap_or(0);
                if h != 0 {
                    let gone = rest.contains("disconnected");
                    if let Some(slot) = c.clients.iter_mut().find(|x| **x == h) {
                        if gone {
                            *slot = 0;
                        }
                    } else if !gone && let Some(slot) = c.clients.iter_mut().find(|x| **x == 0) {
                        *slot = h;
                    }
                }
                if st.flex_bind && !c.bound {
                    // A GUI client announces itself with client_id= (a GUID).
                    if let Some(id) = kv(body, "client_id").filter(|id| id.len() > 8)
                        && !body.contains("disconnected")
                    {
                        let mut cmd: String<80> = String::new();
                        let _ = write!(cmd, "client bind client_id={id}");
                        send(w, &mut c.seq, &cmd).await?;
                        c.bound = true;
                    }
                }
            } else if body.starts_with("transmit ") {
                // Not `transmit band <n> ...`: each band's saved TX
                // settings (rfpower, tunepower), not the power now. Read as
                // the power now they made the menu show whichever band came
                // last (AetherSDR keeps them apart too).
                if !body.starts_with("transmit band") {
                    super::rig::on_transmit(body);
                }
                if let Some(v) = kv(body, "mic_selection") {
                    let mut m = String::new();
                    let _ = m.push_str(&v[..v.len().min(8)]);
                    c.mic = Some(m);
                }
            } else if let Some(m) = body.strip_prefix("meter ") {
                // `7.src=TX-#7.num=1#7.nam=FWDPWR#7.low=0.0#...#7.unit=dBm#`
                let (mut id, mut tx, mut nam) = (0u16, false, "");
                for tok in m.split('#') {
                    let Some((k, v)) = tok.split_once('=') else { continue };
                    let Some((n, key)) = k.split_once('.') else { continue };
                    id = n.trim().parse().unwrap_or(id);
                    match key {
                        "src" => tx = v.starts_with("TX"),
                        "nam" => nam = v,
                        _ => {}
                    }
                }
                if tx && id != 0 {
                    match nam {
                        "FWDPWR" => METER_FWD.store(id, Ordering::Relaxed),
                        "SWR" => METER_SWR.store(id, Ordering::Relaxed),
                        _ => {}
                    }
                }
                let (f, s) = (METER_FWD.load(Ordering::Relaxed), METER_SWR.load(Ordering::Relaxed));
                if !c.meters_narrowed && f != 0 && s != 0 {
                    c.meters_narrowed = true;
                    log::info!("flex: TX meters FWDPWR {f}, SWR {s}");
                    send(w, &mut c.seq, "unsub meter all").await?;
                    let mut cmd: String<24> = String::new();
                    let _ = write!(cmd, "sub meter {f}");
                    send(w, &mut c.seq, &cmd).await?;
                    cmd.clear();
                    let _ = write!(cmd, "sub meter {s}");
                    send(w, &mut c.seq, &cmd).await?;
                }
            } else if body.starts_with("interlock ") {
                if let Some(v) = kv(body, "state") {
                    let on = v == "TRANSMITTING";
                    TX_KNOWN.store(true, Ordering::Relaxed);
                    if ON_AIR.swap(on, Ordering::Relaxed) != on || c.keyed.is_some() {
                        log::info!("flex: interlock {v} {}", kv(body, "reason").unwrap_or(""));
                        super::CHANGED.signal(());
                    }
                }
            }
        }
        'R' => {
            // R<seq>|<code>|... ; 0 and 0x50001000 are both success.
            let mut it = line[1..].split('|');
            let (seq, code) = (it.next().unwrap_or(""), it.next().unwrap_or("0"));
            let seq_n: u32 = seq.parse().unwrap_or(0);
            if code != "0" && !code.eq_ignore_ascii_case("50001000") {
                log::warn!("flex: command {seq} failed: {line}");
                if c.trx && seq_n == c.seq_udp && seq_n != 0 {
                    // Without it nothing is streamed to us: ask again.
                    c.udp_again = true;
                }
                if c.trx && c.tx_asked && seq_n == c.seq_tx {
                    // No transmit stream: give the push-to-talk up.
                    c.tx_asked = false;
                    PTT.store(false, Ordering::Relaxed);
                }
            } else if c.trx && c.tx_asked && seq_n == c.seq_tx {
                let id = u32::from_str_radix(it.next().unwrap_or("").trim(), 16).unwrap_or(0);
                log::info!("flex: TX stream {id:08X}");
                TX_STREAM.store(id, Ordering::Relaxed);
            } else if c.trx && c.rx_asked && seq_n == c.seq_audio {
                let id = u32::from_str_radix(it.next().unwrap_or("").trim(), 16).unwrap_or(0);
                log::info!("flex: audio stream {id:08X}");
                RX_STREAM.store(id, Ordering::Relaxed);
            } else if let Some(list) = it.next()
                && seq_n == c.seq_slices
            {
                // Reply to "slice list": the indices in use. Statuses for them
                // follow from the subscription.
                log::info!("flex: slices in use: {list}");
                let mut mask = 0u8;
                for n in list.split_ascii_whitespace().filter_map(|n| n.parse::<usize>().ok()) {
                    if n < MAX_SLICES {
                        mask |= 1 << n;
                    }
                }
                c.listed = Some(mask);
            }
        }
        _ => {}
    }
    Ok(())
}

fn slice_status(rest: &str, c: &mut Conn) {
    let Some((idx, body)) = rest.split_once(' ') else { return };
    let Ok(idx) = idx.parse::<usize>() else { return };
    if idx >= MAX_SLICES {
        return;
    }
    let (trx, handle) = (c.trx, c.handle);
    super::rig::on_slice(idx, body);
    let s = &mut c.slices[idx];
    s.seen = true;
    if let Some(h) = kv(body, "client_handle").and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
        s.mine = h == handle;
        s.owner = h;
    }
    if let Some(v) = kv(body, "in_use") {
        s.in_use = v == "1";
    }
    if let Some(v) = kv(body, "active") {
        s.active = v == "1";
    }
    if let Some(hz) = kv(body, "RF_frequency").and_then(mhz_str_to_hz) {
        s.freq_hz = hz;
    }
    if let Some(m) = kv(body, "mode") {
        s.mode = Mode::parse(m);
    }
    if let Some(v) = kv(body, "audio_level").and_then(|v| v.parse().ok()) {
        s.audio_level = v;
    }
    if trx && s.mine {
        if let Some(v) = kv(body, "filter_lo").and_then(|v| v.parse::<i32>().ok()) {
            super::flexaudio::FILTER_LO.store(v, Ordering::Relaxed);
        }
        if let Some(v) = kv(body, "filter_hi").and_then(|v| v.parse::<i32>().ok()) {
            super::flexaudio::FILTER_HI.store(v, Ordering::Relaxed);
        }
    }
    publish(&c.slices, trx);
}

/// The slice the GUI has active, else the lowest one in use. In TRX mode
/// only our own client's slices count.
/// The radio has answered `slice list`, and a status for each slice in it
/// has come in (so `mine` is known for all of them).
fn slices_known(c: &Conn) -> bool {
    c.listed.is_some_and(|m| (0..MAX_SLICES).all(|i| m & (1 << i) == 0 || c.slices[i].seen))
}

fn active_slice(sl: &[Slice; MAX_SLICES], trx: bool) -> Option<usize> {
    let ok = |s: &Slice| s.in_use && (!trx || s.mine);
    sl.iter().position(|s| ok(s) && s.active).or_else(|| sl.iter().position(ok))
}

fn publish(sl: &[Slice; MAX_SLICES], trx: bool) {
    super::rig::set_active(active_slice(sl, trx));
    let Some(i) = active_slice(sl, trx) else {
        update(|s| {
            s.label.clear();
            let _ = s.label.push_str("Flex: no slice open");
            s.mode = None;
        });
        return;
    };
    let slice = sl[i];
    update(|s| {
        s.label.clear();
        let _ = write!(s.label, "Flex {}slice {}", if trx { "TRX " } else { "" }, (b'A' + i as u8) as char);
        if slice.freq_hz != 0 {
            s.radio_freq(slice.freq_hz);
        }
        s.mode = slice.mode;
        s.volume = slice.audio_level;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_ip() {
        let p = b"\x38\x52 discovery_protocol_version=3.0.0.2 model=FLEX-6600 public_ip=1.2.3.4 ip=192.168.0.10 port=4992";
        assert_eq!(find_ip(p), Some(Ipv4Address::new(192, 168, 0, 10)));
    }
}
