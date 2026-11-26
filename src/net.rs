//! A connection that is plain TCP or TLS 1.3, for the UberSDR links.
//!
//! At home the UberSDR server is `http://<ubersdr-host>:8080`. Away from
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

/// The encrypted record buffers a TLS link needs (in PSRAM, with the
/// caller's other buffers): a whole TLS record in, a modest one out.
pub const TLS_RD: usize = 16_640;
pub const TLS_WR: usize = 2_048;

/// The home server, used while the setting is blank.
pub const HOME: &str = "http://<ubersdr-host>:8080";

/// Where the UberSDR server is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub tls: bool,
    pub host: String<64>,
    pub port: u16,
}

impl Server {
    /// From the setting: `https://name`, `http://host:port`, `host:port`
    /// (plain), a bare name (HTTPS, 443) or a bare IP address (plain, 8080).
    pub fn parse(s: &str) -> Server {
        let s = s.trim();
        let s = if s.is_empty() { HOME } else { s };
        let (scheme, rest) = match s.split_once("://") {
            Some((sc, r)) => (Some(sc.eq_ignore_ascii_case("https")), r),
            None => (None, s),
        };
        let rest = rest.split('/').next().unwrap_or("");
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().ok()),
            None => (rest, None),
        };
        let is_ip = host.parse::<Ipv4Address>().is_ok();
        let tls = scheme.unwrap_or(port.is_none() && !is_ip);
        let port = port.unwrap_or(if tls { 443 } else if scheme.is_some() { 80 } else { 8080 });
        let mut h: String<64> = String::new();
        let _ = h.push_str(&host[..host.len().min(64)]);
        Server { tls, host: h, port }
    }

    /// The setting as saved now.
    pub fn current() -> Server {
        Server::parse(crate::shared::settings().uber_server.as_str())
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
    Connect,
    /// The TLS handshake failed.
    Handshake,
    /// Reading or writing failed, or the peer closed.
    Io,
}

/// The chip's hardware random numbers, as the TLS library wants them. (The
/// radio is on whenever a connection is made, which is what makes them
/// truly random.)
struct HwRng;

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

/// An open link to the server. The TLS state and the handshake's working
/// memory live on the heap while they are needed: kept in the tasks, they
/// took 9.5 KB that core 0's stack does not have to spare (it was left with
/// 8.9 KB; 2026-11-26).
pub enum Conn<'a> {
    Plain(TcpSocket<'a>),
    Tls(Box<TlsConnection<'a, TcpSocket<'a>, Aes128GcmSha256>>),
}

impl<'a> Conn<'a> {
    /// Connect, and do the TLS handshake if the server wants TLS. `rx` /
    /// `tx` are the TCP socket's buffers, `tls_rd` / `tls_wr` the record
    /// buffers (unused on a plain link).
    pub async fn open(
        stack: Stack<'static>,
        srv: &Server,
        rx: &'a mut [u8],
        tx: &'a mut [u8],
        tls_rd: &'a mut [u8],
        tls_wr: &'a mut [u8],
    ) -> Result<Conn<'a>, NetErr> {
        let ip = resolve(stack, &srv.host).await?;
        let mut sock = TcpSocket::new(stack, rx, tx);
        sock.set_timeout(Some(Duration::from_secs(10)));
        sock.connect(IpEndpoint::new(IpAddress::Ipv4(ip), srv.port)).await.map_err(|_| NetErr::Connect)?;
        if !srv.tls {
            return Ok(Conn::Plain(sock));
        }
        let mut tls = Box::new(TlsConnection::new(sock, tls_rd, tls_wr));
        let config = TlsConfig::new().with_server_name(&srv.host);
        let t0 = embassy_time::Instant::now();
        let ctx = TlsContext::new(&config, UnsecureProvider::new::<Aes128GcmSha256>(HwRng));
        match Box::pin(tls.open(ctx)).await {
            Ok(()) => {
                log::info!("net: TLS to {} up in {} ms", srv.host, t0.elapsed().as_millis());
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
            Conn::Tls(t) => t.read(buf).await.map_err(|_| NetErr::Io),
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
                t.write_all(buf).await.map_err(|_| NetErr::Io)?;
                t.flush().await.map_err(|_| NetErr::Io)
            }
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
