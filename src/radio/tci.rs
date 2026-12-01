//! AetherSDR link: TCI over a WebSocket (default port 50001).
//!
//! TCI is text: `command:arg,arg;` with several per frame. We use receiver 0
//! and VFO A only:
//! - `vfo:0,0,<Hz>;` tune / report frequency;
//! - `modulation:0,<mode>;` set / report mode (AetherSDR lower-cases it);
//! - `volume:<dB>;` master AF volume, -60..0 dB (-60 = silent). Never send
//!   `volume:0` meaning "off": AetherSDR reads 0 dB as FULL volume (#3502).
//!   AetherSDR echoes `volume:<dB>;`, older builds a percent; positive = %.
//!
//! The WebSocket client is the minimum TCI needs: one upgrade request, masked
//! text frames out, unmasked frames in, ping answered, everything else skipped.

use core::fmt::Write as _;

use embassy_futures::select::{Either3, select3};
use embassy_net::{IpAddress, IpEndpoint, Ipv4Address, Stack, tcp::TcpSocket};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::{Read, Write};
use heapless::{String, Vec};

use super::{CMDS, Cmd, Link, Mode, update};
use crate::settings::Settings;

/// percent (index) -> dB, matching AetherSDR's `volumePercentFromDb`
/// (percent = 100 * 10^(dB/20)). Generated, rounded to whole dB.
const PCT_TO_DB: [i8; 101] = [
    -60, -40, -34, -30, -28, -26, -24, -23, -22, -21, -20, -19, -18, -18, -17, -16, -16, -15, -15, -14, -14, -14,
    -13, -13, -12, -12, -12, -11, -11, -11, -10, -10, -10, -10, -9, -9, -9, -9, -8, -8, -8, -8, -8, -7, -7, -7, -7,
    -7, -6, -6, -6, -6, -6, -6, -5, -5, -5, -5, -5, -5, -4, -4, -4, -4, -4, -4, -4, -3, -3, -3, -3, -3, -3, -3, -3,
    -2, -2, -2, -2, -2, -2, -2, -2, -2, -2, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 0, 0, 0, 0, 0, 0,
];

fn db_to_pct(db: i32) -> u8 {
    if db <= -60 {
        return 0;
    }
    // Smallest percent whose dB reaches `db`.
    PCT_TO_DB.iter().position(|&d| d as i32 >= db).unwrap_or(100) as u8
}

pub async fn run(stack: Stack<'static>, st: &'static Settings) -> ! {
    loop {
        update(|s| {
            s.link = Link::Connecting;
            s.label.clear();
            let _ = s.label.push_str("TCI: connecting");
        });
        let Ok(ip) = st.tci_host.parse::<Ipv4Address>() else {
            update(|s| {
                s.label.clear();
                let _ = s.label.push_str("TCI: set host on web page");
            });
            Timer::after(Duration::from_secs(30)).await;
            continue;
        };

        let mut rx = [0u8; 4096];
        let mut tx = [0u8; 512];
        let mut sock = TcpSocket::new(stack, &mut rx, &mut tx);
        sock.set_timeout(Some(Duration::from_secs(60)));
        sock.set_keep_alive(Some(Duration::from_secs(15)));
        match sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), st.tci_port)).await {
            Ok(()) => {
                let r = session(&mut sock, ip, st.tci_port).await;
                log::warn!("tci: session ended: {r:?}");
            }
            Err(e) => log::warn!("tci: connect {ip}:{} failed: {e:?}", st.tci_port),
        }
        sock.abort();
        update(|s| s.link = Link::Connecting);
        Timer::after(Duration::from_secs(3)).await;
    }
}

#[derive(Debug)]
enum End {
    Closed,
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

async fn session(sock: &mut TcpSocket<'_>, ip: Ipv4Address, port: u16) -> Result<(), End> {
    // --- HTTP upgrade
    let mut req: String<256> = String::new();
    let _ = write!(
        req,
        "GET / HTTP/1.1\r\nHost: {ip}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a25vYi1kaWFsLXZ1MmNwbA==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await?;
    let mut head: Vec<u8, 1024> = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        sock.read_exact(&mut b).await?;
        if head.push(b[0]).is_err() {
            return Err(End::Handshake);
        }
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        log::warn!("tci: upgrade refused: {:?}", core::str::from_utf8(&head).unwrap_or("?"));
        return Err(End::Handshake);
    }
    log::info!("tci: connected");

    let (mut r, mut w) = sock.split();
    let mut payload: Vec<u8, 2048> = Vec::new();
    let mut vol_sent_at: Option<Instant> = None;

    loop {
        // Only a single byte is read inside the select, so a command arriving
        // mid-frame can't lose part of a header.
        let mut first = [0u8; 1];
        match select3(r.read(&mut first), CMDS.receive(), Timer::after(Duration::from_secs(20))).await {
            Either3::First(res) => {
                if res? == 0 {
                    return Err(End::Closed);
                }
                let mut b1 = [0u8; 1];
                r.read_exact(&mut b1).await?;
                let opcode = first[0] & 0x0F;
                let masked = b1[0] & 0x80 != 0;
                let mut len = (b1[0] & 0x7F) as u64;
                if len == 126 {
                    let mut l = [0u8; 2];
                    r.read_exact(&mut l).await?;
                    len = u16::from_be_bytes(l) as u64;
                } else if len == 127 {
                    let mut l = [0u8; 8];
                    r.read_exact(&mut l).await?;
                    len = u64::from_be_bytes(l);
                }
                let mut mask = [0u8; 4];
                if masked {
                    r.read_exact(&mut mask).await?;
                }
                // Read the payload, keeping what fits (TCI text is short;
                // binary audio/IQ is never requested and just skipped).
                payload.clear();
                let mut left = len;
                let mut chunk = [0u8; 256];
                while left > 0 {
                    let n = left.min(chunk.len() as u64) as usize;
                    r.read_exact(&mut chunk[..n]).await?;
                    let _ = payload.extend_from_slice(&chunk[..n.min(payload.capacity() - payload.len())]);
                    left -= n as u64;
                }
                if masked {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= mask[i % 4];
                    }
                }
                match opcode {
                    0x1 | 0x0 => {
                        if let Ok(text) = core::str::from_utf8(&payload) {
                            for msg in text.split(';') {
                                handle(msg.trim(), vol_sent_at);
                            }
                        }
                    }
                    0x8 => return Err(End::Closed),
                    0x9 => frame(&mut w, 0xA, &payload).await?, // ping -> pong
                    _ => {}
                }
            }
            Either3::Second(cmd) => {
                let mut text: String<48> = String::new();
                match cmd {
                    Cmd::Tune(hz) => {
                        let _ = write!(text, "vfo:0,0,{hz};");
                    }
                    Cmd::Mode(m) => {
                        let _ = write!(text, "modulation:0,{};", m.tci_name());
                    }
                    Cmd::Volume(v) => {
                        let _ = write!(text, "volume:{};", PCT_TO_DB[v.min(100) as usize]);
                        vol_sent_at = Some(Instant::now());
                    }
                    // Push-to-talk and the Radio list are Flex only.
                    Cmd::Ptt | Cmd::Rig(_) => continue,
                }
                frame(&mut w, 0x1, text.as_bytes()).await?;
            }
            Either3::Third(()) => frame(&mut w, 0x9, b"").await?, // keep NAT/idle timers happy
        }
    }
}

/// Send one masked frame (clients must mask).
async fn frame(w: &mut embassy_net::tcp::TcpWriter<'_>, opcode: u8, data: &[u8]) -> Result<(), End> {
    let t = Instant::now().as_ticks() as u32;
    let mask = t.wrapping_mul(2_654_435_761).to_le_bytes();
    let mut out: Vec<u8, 160> = Vec::new();
    let _ = out.push(0x80 | opcode);
    let _ = out.push(0x80 | data.len().min(125) as u8);
    let _ = out.extend_from_slice(&mask);
    for (i, b) in data.iter().take(125).enumerate() {
        let _ = out.push(b ^ mask[i % 4]);
    }
    w.write_all(&out).await?;
    Ok(())
}

fn handle(msg: &str, vol_sent_at: Option<Instant>) {
    let Some((cmd, args)) = msg.split_once(':') else {
        if msg.eq_ignore_ascii_case("ready") {
            update(|s| {
                s.link = Link::Up;
                s.label.clear();
                let _ = s.label.push_str("AetherSDR TCI");
            });
        }
        return;
    };
    let mut a = args.split(',');
    match cmd.to_ascii_lowercase_str() {
        Some("vfo") => {
            let (rx, ch, hz) = (a.next(), a.next(), a.next());
            if rx == Some("0") && ch == Some("0")
                && let Some(hz) = hz.and_then(|h| h.parse::<u32>().ok())
            {
                update(|s| {
                    s.link = Link::Up;
                    s.radio_freq(hz);
                });
            }
        }
        Some("modulation") => {
            if a.next() == Some("0")
                && let Some(m) = a.next().and_then(Mode::parse)
            {
                update(|s| s.mode = Some(m));
            }
        }
        Some("volume") => {
            // Our own change echoes back rounded to whole dB; don't let the
            // echo drag the dial's finer percent value around.
            if vol_sent_at.is_some_and(|t| t.elapsed() < Duration::from_millis(600)) {
                return;
            }
            let parts: Vec<&str, 2> = args.split(',').take(2).collect();
            let raw = parts.last().and_then(|v| v.parse::<i32>().ok());
            if let Some(raw) = raw {
                let pct = if raw >= 1 { raw.min(100) as u8 } else { db_to_pct(raw) };
                update(|s| s.volume = pct);
            }
        }
        _ => {}
    }
}

/// TCI command names arrive in either case; compare lower-case.
trait LowerStr {
    fn to_ascii_lowercase_str(&self) -> Option<&'static str>;
}

impl LowerStr for str {
    fn to_ascii_lowercase_str(&self) -> Option<&'static str> {
        ["vfo", "modulation", "volume"].into_iter().find(|k| self.eq_ignore_ascii_case(k))
    }
}
