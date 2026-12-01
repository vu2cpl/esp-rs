//! A connection that is plain TCP or TLS 1.3, for the UberSDR links.
//!
//! At home the UberSDR server is the shack one (`shack.env`). Away from
//! home it is reached through UberSDR's tunnel, e.g.
//! `https://vu2cpl.tunnel.ubersdr.org`: HTTPS only (plain HTTP answers 308),
//! TLS 1.3, `TLS_AES_128_GCM_SHA256`, HTTP/1.1 (checked 2026-11-26). The
//! server is the "UberSDR server" field of the setup page
//! (`Settings::uber_server`); blank = the home address.
//!
//! TLS is `embedded-tls` (TLS 1.3 only, no allocator). **The server's
//! certificate is not checked** (`UnsecureProvider`): the link is encrypted
//! but not authenticated. That is accepted for listening to a receiver;
//! it would not be for anything that carries a password.

extern crate alloc;

use alloc::boxed::Box;

use embassy_net::{
    IpAddress, IpEndpoint, Ipv4Address, Stack,
    dns::DnsQueryType,
    tcp::TcpSocket,
};
use embassy_time::Duration;
use embedded_io_async::Write as _;
use embedded_tls::{Aes128GcmSha256, TlsConfig, TlsConnection, TlsContext, UnsecureProvider};
use heapless::String;

/// The buffers a TLS link needs (in PSRAM, with the caller's other
/// buffers): the TLS layer's record buffers (a whole record in, a modest
/// one out) and the one a record is collected in before the TLS layer sees
/// it (see `Sock`). All-zero is a valid `TlsMem`.
pub struct TlsMem {
    pub rd: [u8; 16_640],
    pub wr: [u8; 2_048],
    pub inp: [u8; 16_648],
}

/// The home server, used while the setting is blank.
pub const HOME: &str = crate::shack::UBERSDR;
/// The shack's own UberSDR tunnel: on a network where [`HOME`] answers,
/// the dial uses [`HOME`] instead (the trip out to ubersdr.org and back
/// in dropped out where the LAN was clean, 2026-12-01).
pub const UBER_TUNNEL: &str = "vu2cpl.tunnel.ubersdr.org";
/// [`HOME`] answered at the last check: 0 not checked, 1 yes, 2 no.
static AT_HOME: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
/// When [`AT_HOME`] was decided (ms since boot).
static AT_HOME_MS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// When the UberSDR setting is the shack's tunnel, see whether the box
/// answers on the LAN (a TCP connect, 2 s at most; again after 60 s).
/// [`Server::current`] then picks [`HOME`].
pub async fn check_home(stack: Stack<'static>) {
    use core::sync::atomic::Ordering::Relaxed;
    let tunnel = crate::shared::with_settings(|s| Server::parse(s.uber_server.as_str()).host == UBER_TUNNEL);
    let now = embassy_time::Instant::now().as_millis() as u32;
    if !tunnel || (AT_HOME.load(Relaxed) != 0 && now.wrapping_sub(AT_HOME_MS.load(Relaxed)) < 60_000) {
        return;
    }
    let home = Server::parse(HOME);
    let Ok(ip) = home.host.parse::<Ipv4Address>() else { return };
    let (mut rb, mut tb) = ([0u8; 64], [0u8; 64]);
    let mut sock = TcpSocket::new(stack, &mut rb, &mut tb);
    let ok = matches!(
        embassy_time::with_timeout(Duration::from_secs(2), sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), home.port))).await,
        Ok(Ok(()))
    );
    sock.abort();
    let _ = embassy_time::with_timeout(Duration::from_millis(200), sock.flush()).await;
    let was = AT_HOME.swap(if ok { 1 } else { 2 }, Relaxed);
    AT_HOME_MS.store(now, Relaxed);
    if was != if ok { 1 } else { 2 } {
        log::info!("net: {}", if ok { "home UberSDR answers on the LAN: using it, not the tunnel" } else { "home UberSDR not on this network: using the tunnel" });
    }
}

/// The shack's OpenWebRX+ (OWRX Receiver mode's setting left blank).
pub const OWRX_HOME: &str = crate::shack::OWRX;

/// Where the receiver is: an UberSDR server, or an OpenWebRX one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub tls: bool,
    pub host: String<64>,
    pub port: u16,
    /// An OpenWebRX / OpenWebRX+ receiver (the setting starts `owrx:`).
    pub owrx: bool,
    /// Where it is served under (`/websdr` for `https://host/websdr/`),
    /// empty at the root (OpenWebRX only).
    pub path: String<24>,
}

/// The setting's mark for an OpenWebRX receiver: `owrx:https://host/`.
pub const OWRX: &str = "owrx:";

impl Server {
    /// From the setting: `https://name`, `http://host:port`, `host:port`
    /// (plain), a bare name (HTTPS, 443) or a bare IP address (plain, 8080).
    /// `owrx:` in front: an OpenWebRX receiver (plain without a port: 8073).
    pub fn parse(s: &str) -> Server {
        let s = s.trim();
        let s = if s.is_empty() { HOME } else { s };
        let (owrx, s) = match s.strip_prefix(OWRX) {
            Some(r) => (true, r.trim()),
            None => (false, s),
        };
        let (scheme, rest) = match s.split_once("://") {
            Some((sc, r)) => (Some(sc.eq_ignore_ascii_case("https")), r),
            None => (None, s),
        };
        let (rest, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let mut path: String<24> = String::new();
        if owrx {
            let t = tail.trim_end_matches('/');
            if !t.is_empty() {
                let _ = path.push('/');
                let _ = path.push_str(&t[..t.len().min(23)]);
            }
        }
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().ok()),
            None => (rest, None),
        };
        let is_ip = host.parse::<Ipv4Address>().is_ok();
        let tls = scheme.unwrap_or(port.is_none() && !is_ip);
        let port = port.unwrap_or(if tls { 443 } else if scheme.is_some() { 80 } else if owrx { 8073 } else { 8080 });
        let mut h: String<64> = String::new();
        let _ = h.push_str(&host[..host.len().min(64)]);
        Server { tls, host: h, port, owrx, path }
    }

    /// An HTTPS server by name (the lists).
    pub fn https(host: &str) -> Server {
        let mut h: String<64> = String::new();
        let _ = h.push_str(&host[..host.len().min(64)]);
        Server { tls: true, host: h, port: 443, owrx: false, path: String::new() }
    }

    /// An OpenWebRX receiver's address, `owrx:` in front or not; blank =
    /// the shack's ([`OWRX_HOME`]).
    pub fn parse_owrx(s: &str) -> Server {
        let s = s.trim();
        let s = s.strip_prefix(OWRX).unwrap_or(s).trim();
        let mut t: String<80> = String::new();
        let _ = t.push_str(OWRX);
        let _ = t.push_str(if s.is_empty() { OWRX_HOME } else { &s[..s.len().min(72)] });
        Server::parse(&t)
    }

    /// The receiver the mode uses, as saved now: OWRX Receiver mode's
    /// OpenWebRX server, else the UberSDR server.
    pub fn current() -> Server {
        if crate::radio::receiver::OWRX.load(core::sync::atomic::Ordering::Relaxed) {
            crate::shared::with_settings(|s| Server::parse_owrx(s.owrx_server.as_str()))
        } else {
            let srv = crate::shared::with_settings(|s| Server::parse(s.uber_server.as_str()));
            if srv.host == UBER_TUNNEL && AT_HOME.load(core::sync::atomic::Ordering::Relaxed) == 1 {
                return Server::parse(HOME);
            }
            srv
        }
    }

    /// The `Host:` header's value.
    pub fn host_header(&self) -> String<72> {
        use core::fmt::Write as _;
        let mut s: String<72> = String::new();
        if self.port == if self.tls { 443 } else { 80 } {
            let _ = s.push_str(&self.host);
        } else {
            let _ = write!(s, "{}:{}", self.host, self.port);
        }
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetErr {
    /// The name did not resolve.
    Dns,
    /// No server is set (blank field, nothing to fall back on).
    NoServer,
    Connect,
    /// The TLS handshake failed.
    Handshake,
    /// Reading or writing failed, or the peer closed.
    Io,
}

/// The chip's hardware random numbers, as the TLS library wants them. (The
/// radio is on whenever a connection is made, which is what makes them
/// truly random.)
pub struct HwRng;

impl embedded_tls::CryptoRng for HwRng {}

impl rand_core::RngCore for HwRng {
    fn next_u32(&mut self) -> u32 {
        esp_hal::rng::Rng::new().random()
    }
    fn next_u64(&mut self) -> u64 {
        (self.next_u32() as u64) << 32 | self.next_u32() as u64
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for c in dest.chunks_mut(4) {
            let v = self.next_u32().to_le_bytes();
            c.copy_from_slice(&v[..c.len()]);
        }
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

/// The address of `host`: itself if it is one, else a DNS lookup.
pub async fn resolve(stack: Stack<'static>, host: &str) -> Result<Ipv4Address, NetErr> {
    if let Ok(ip) = host.parse::<Ipv4Address>() {
        return Ok(ip);
    }
    // No server set (a site dial with the field blank): nothing to look up.
    if host.is_empty() {
        return Err(NetErr::NoServer);
    }
    match stack.dns_query(host, DnsQueryType::A).await {
        Ok(v) => match v.first() {
            Some(IpAddress::Ipv4(ip)) => Ok(*ip),
            _ => Err(NetErr::Dns),
        },
        Err(e) => {
            log::warn!("net: lookup of {host} failed: {e:?}");
            Err(NetErr::Dns)
        }
    }
}

/// The TCP socket under a TLS link, made safe to interrupt.
///
/// embedded-tls 0.19 cannot have a read dropped part-way through a record:
/// the 5-byte header it has taken is lost, and resuming with part of the
/// body in its buffer indexes out of range and panics (record_reader.rs:191;
/// both seen 2026-11-26). The audio and spectrum loops read with `select`
/// against a timer many times a second, so reads are dropped all the time.
/// Here a whole record is collected first, in this struct's own buffer
/// (what has arrived survives a dropped read), and only then handed to the
/// TLS layer: its reads for one record all complete at once, so it is never
/// waiting, and never dropped, in the middle of one.
pub struct Sock<'a> {
    s: TcpSocket<'a>,
    /// The record being collected: header and body.
    buf: &'a mut [u8],
    /// Bytes of it that have arrived.
    have: usize,
    /// Its full length, header included (0 = header not complete yet).
    need: usize,
    /// Bytes of it already handed to the TLS layer.
    pos: usize,
    /// MEASURING (tunnel bring-up): records, bytes, the largest record and
    /// the longest wait between records in the current 10 s, and when the
    /// last record completed / the 10 s began.
    stat: (u32, u32, u32, u32),
    last_rec: embassy_time::Instant,
    stat_at: embassy_time::Instant,
}

impl embedded_io_async::ErrorType for Sock<'_> {
    type Error = embassy_net::tcp::Error;
}

impl embedded_io_async::Read for Sock<'_> {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, Self::Error> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.need != 0 && self.have == self.need {
                let n = out.len().min(self.need - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                if self.pos == self.need {
                    (self.have, self.need, self.pos) = (0, 0, 0);
                }
                return Ok(n);
            }
            let target = if self.have < 5 { 5 } else { self.need };
            let n = self.s.read(&mut self.buf[self.have..target]).await?;
            if n == 0 {
                return Ok(0);
            }
            self.have += n;
            if self.need != 0 && self.have == self.need {
                let now = embassy_time::Instant::now();
                let gap = (now - self.last_rec).as_millis() as u32;
                self.last_rec = now;
                self.stat = (self.stat.0 + 1, self.stat.1 + self.need as u32, self.stat.2.max(self.need as u32), self.stat.3.max(gap));
                if (now - self.stat_at).as_secs() >= 10 {
                    log::info!(
                        "net: {} records, {} B, largest {} B, longest gap {} ms in 10 s",
                        self.stat.0,
                        self.stat.1,
                        self.stat.2,
                        self.stat.3
                    );
                    self.stat = (0, 0, 0, 0);
                    self.stat_at = now;
                }
            }
            if self.have == 5 && self.need == 0 {
                let len = u16::from_be_bytes([self.buf[3], self.buf[4]]) as usize;
                // A record that cannot fit is a broken stream: say "closed".
                if 5 + len > self.buf.len() {
                    return Ok(0);
                }
                self.need = 5 + len;
            }
        }
    }
}

impl embedded_io_async::Write for Sock<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.s.write(buf).await
    }
    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.s.flush().await
    }
}

/// An open link to the server. The TLS state and the handshake's working
/// memory live on the heap while they are needed: kept in the tasks, they
/// took 9.5 KB that core 0's stack does not have to spare (it was left with
/// 8.9 KB; 2026-11-26).
pub enum Conn<'a> {
    Plain(TcpSocket<'a>),
    Tls(Box<TlsConnection<'a, Sock<'a>, Aes128GcmSha256>>),
}

impl<'a> Conn<'a> {
    /// Connect, and do the TLS handshake if the server wants TLS. `rx` /
    /// `tx` are the TCP socket's buffers, `tls` the TLS link's (unused on a
    /// plain link).
    pub async fn open(
        stack: Stack<'static>,
        srv: &Server,
        rx: &'a mut [u8],
        tx: &'a mut [u8],
        tls: &'a mut TlsMem,
    ) -> Result<Conn<'a>, NetErr> {
        let TlsMem { rd: tls_rd, wr: tls_wr, inp: tls_in } = tls;
        let ip = resolve(stack, &srv.host).await?;
        let mut sock = TcpSocket::new(stack, rx, tx);
        sock.set_timeout(Some(Duration::from_secs(10)));
        sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), srv.port)).await.map_err(|_| NetErr::Connect)?;
        if !srv.tls {
            return Ok(Conn::Plain(sock));
        }
        let now = embassy_time::Instant::now();
        let sock = Sock { s: sock, buf: tls_in, have: 0, need: 0, pos: 0, stat: (0, 0, 0, 0), last_rec: now, stat_at: now };
        let mut tls = Box::new(TlsConnection::new(sock, &mut tls_rd[..], &mut tls_wr[..]));
        // RSA as well as ECDSA: the receiver directory (instances.ubersdr.org)
        // signs with RSA and refused a hello without it ("HandshakeFailure",
        // 2026-11-26); the tunnels sign with ECDSA. Nothing is verified
        // either way (see the module note).
        let config = TlsConfig::new().with_server_name(&srv.host).enable_rsa_signatures();
        let t0 = embassy_time::Instant::now();
        let ctx = TlsContext::new(&config, UnsecureProvider::new::<Aes128GcmSha256>(HwRng));
        match Box::pin(tls.open(ctx)).await {
            Ok(()) => {
                log::info!("net: TLS to {} up in {} ms, heap free {} B", srv.host, t0.elapsed().as_millis(), esp_alloc::HEAP.free());
                Ok(Conn::Tls(tls))
            }
            Err(e) => {
                log::warn!("net: TLS handshake with {} failed: {e:?}", srv.host);
                Err(NetErr::Handshake)
            }
        }
    }

    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetErr> {
        match self {
            Conn::Plain(s) => s.read(buf).await.map_err(|_| NetErr::Io),
            Conn::Tls(t) => {
                t.read(buf).await.map_err(|e| {
                    log::warn!("net: TLS read: {e:?}");
                    NetErr::Io
                })
            }
        }
    }

    /// Fill `buf` or fail (a close before it is full is a failure).
    pub async fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), NetErr> {
        let mut n = 0;
        while n < buf.len() {
            match self.read(&mut buf[n..]).await? {
                0 => return Err(NetErr::Io),
                k => n += k,
            }
        }
        Ok(())
    }

    /// Send all of `buf` now (a TLS record is flushed to the socket).
    pub async fn write_all(&mut self, buf: &[u8]) -> Result<(), NetErr> {
        match self {
            Conn::Plain(s) => s.write_all(buf).await.map_err(|_| NetErr::Io),
            Conn::Tls(t) => {
                t.write_all(buf).await.map_err(|e| {
                    log::warn!("net: TLS write: {e:?}");
                    NetErr::Io
                })?;
                t.flush().await.map_err(|_| NetErr::Io)
            }
        }
    }

    /// Close in good order: a plain link sends its FIN and waits a moment
    /// for it to leave; a TLS link is dropped (its socket then closes).
    pub async fn close(self) {
        if let Conn::Plain(mut s) = self {
            s.close();
            let _ = embassy_time::with_timeout(Duration::from_millis(300), s.flush()).await;
            s.abort();
        }
    }

    /// Drop the link at once.
    pub fn abort(self) {
        if let Conn::Plain(mut s) = self {
            s.abort();
        }
        // A TLS link's socket is aborted when it is dropped here.
    }
}
