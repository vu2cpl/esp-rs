//! Flex 6000 link: the SmartSDR TCP API on port 4992, straight to the radio.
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

use embassy_futures::select::{Either, Either3, select, select3};
use embassy_net::{
    IpAddress, IpEndpoint, Ipv4Address, Stack,
    tcp::TcpSocket,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, Timer};
use embedded_io_async::Write;
use heapless::String;

use super::{CMDS, Cmd, Link, Mode, kv, mhz_str_to_hz, update};
use crate::settings::Settings;

const API_PORT: u16 = 4992;
/// Discovery broadcasts: VITA-49 on 4991 (firmware after v1.1.3), the older
/// format on 4992. We listen on both.
const DISCOVERY_PORTS: [u16; 2] = [4991, 4992];

#[derive(Clone, Copy, Default)]
struct Slice {
    in_use: bool,
    active: bool,
    freq_hz: u32,
    mode: Option<Mode>,
    audio_level: u8,
}

const MAX_SLICES: usize = 8;

pub async fn run(stack: Stack<'static>, st: Settings) -> ! {
    loop {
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
                    discover(stack).await
                }
            },
        };
        log::info!("flex: connecting to {ip}:{API_PORT}");
        update(|s| {
            s.label.clear();
            let _ = write!(s.label, "Flex {ip}");
        });

        let mut rx = [0u8; 4096];
        let mut tx = [0u8; 512];
        let mut sock = TcpSocket::new(stack, &mut rx, &mut tx);
        sock.set_timeout(Some(Duration::from_secs(60)));
        sock.set_keep_alive(Some(Duration::from_secs(15)));
        match sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), API_PORT)).await {
            Ok(()) => {
                let r = session(&mut sock, &st).await;
                log::warn!("flex: session ended: {r:?}");
            }
            Err(e) => log::warn!("flex: connect failed: {e:?}"),
        }
        sock.abort();
        update(|s| s.link = Link::Connecting);
        Timer::after(Duration::from_secs(3)).await;
    }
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
}

async fn send(w: &mut embassy_net::tcp::TcpWriter<'_>, seq: &mut u32, cmd: &str) -> Result<(), End> {
    let mut line: String<128> = String::new();
    let _ = write!(line, "C{}|{}\n", *seq, cmd);
    *seq = seq.wrapping_add(1);
    log::debug!("flex > {}", line.trim_end());
    w.write_all(line.as_bytes()).await?;
    Ok(())
}

async fn session(sock: &mut TcpSocket<'_>, st: &Settings) -> Result<(), End> {
    let (mut r, mut w) = sock.split();
    let mut c = Conn { seq: 1, slices: [Slice::default(); MAX_SLICES], subscribed: false, bound: false };
    // Slice statuses are long: 1,610 characters on the 6600 (a 1 KB buffer
    // dropped every one, so the dial always said "no slice open").
    let mut line: String<4096> = String::new();
    let mut too_long = false;
    let mut buf = [0u8; 512];

    loop {
        let ev = select3(r.read(&mut buf), CMDS.receive(), Timer::after(Duration::from_secs(10))).await;
        match ev {
            Either3::First(res) => {
                let n = res?;
                if n == 0 {
                    return Err(End::Closed);
                }
                for &b in &buf[..n] {
                    if b == b'\n' {
                        if !too_long {
                            handle_line(&line, &mut c, &mut w, st).await?;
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
                let Some(idx) = active_slice(&c.slices) else {
                    log::warn!("flex: no slice in use, dropping {cmd:?}");
                    continue;
                };
                let mut text: String<64> = String::new();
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
                }
                send(&mut w, &mut c.seq, &text).await?;
            }
            Either3::Third(()) => {
                // Nothing for 10 s: a cheap request proves the link is alive
                // (the TCP timeout then catches a dead radio).
                if c.subscribed {
                    send(&mut w, &mut c.seq, "ping").await?;
                }
            }
        }
    }
}

async fn handle_line(
    line: &str,
    c: &mut Conn,
    w: &mut embassy_net::tcp::TcpWriter<'_>,
    st: &Settings,
) -> Result<(), End> {
    let Some(kind) = line.chars().next() else { return Ok(()) };
    match kind {
        'V' => log::info!("flex: radio API {}", &line[1..]),
        'H' => {
            log::info!("flex: our handle {}", &line[1..]);
            if !c.subscribed {
                // No "client program": SmartSDR 1.4 rejects it, and nothing
                // needs it (esp32-vukeyer).
                send(w, &mut c.seq, "sub slice all").await?;
                send(w, &mut c.seq, "sub client all").await?;
                send(w, &mut c.seq, "slice list").await?;
                c.subscribed = true;
                update(|s| s.link = Link::Up);
            }
        }
        'S' => {
            let Some((_, body)) = line.split_once('|') else { return Ok(()) };
            if let Some(rest) = body.strip_prefix("slice ") {
                slice_status(rest, c);
            } else if body.starts_with("client 0x") && st.flex_bind && !c.bound {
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
        }
        'R' => {
            // R<seq>|<code>|... ; 0 and 0x50001000 are both success.
            let mut it = line[1..].split('|');
            let (seq, code) = (it.next().unwrap_or(""), it.next().unwrap_or("0"));
            if code != "0" && !code.eq_ignore_ascii_case("50001000") {
                log::warn!("flex: command {seq} failed: {line}");
            } else if let Some(list) = it.next()
                && !list.is_empty()
                && list.split(' ').all(|t| t.parse::<u8>().is_ok())
            {
                // Reply to "slice list": the indices in use. Statuses for them
                // follow from the subscription.
                log::info!("flex: slices in use: {list}");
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
    let s = &mut c.slices[idx];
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
    publish(&c.slices);
}

/// The slice the GUI has active, else the lowest one in use.
fn active_slice(sl: &[Slice; MAX_SLICES]) -> Option<usize> {
    sl.iter()
        .position(|s| s.in_use && s.active)
        .or_else(|| sl.iter().position(|s| s.in_use))
}

fn publish(sl: &[Slice; MAX_SLICES]) {
    let Some(i) = active_slice(sl) else {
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
        let _ = write!(s.label, "Flex slice {}", (b'A' + i as u8) as char);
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
        let p = b"\x38\x52 discovery_protocol_version=3.0.0.2 model=FLEX-6600 public_ip=1.2.3.4 ip=<flex-ip> port=4992";
        assert_eq!(find_ip(p), Some(Ipv4Address::new(192, 168, 0, 10)));
    }
}
