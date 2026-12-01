//! The dial's TLS 1.2 client (src/tls12.rs) on the Mac.
//!
//!   tls12test HOST PORT                 handshake, send "GET /", print the reply
//!   tls12test HOST PORT wan HANDLE [S]  the radio's SmartLink port: handshake,
//!                                       `wan validate`, `ping` every 5 s for S s
//!                                       (default 20), print what the radio sends
//!   tls12test HOST PORT gui HANDLE [S]  as `wan`, but after the radio's handle send
//!                                       the dial's Flex TRX opening commands (as a
//!                                       GUI client with a test id, never the dial's)
//!   tls12test HOST PORT state HANDLE [S] as `wan`, plus `sub client all` and
//!                                       `slice list` (read-only)

#[path = "../../../src/tls12.rs"]
mod tls12;

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

struct Tcp(TcpStream);

impl embedded_io_async::ErrorType for Tcp {
    type Error = std::io::Error;
}
impl embedded_io_async::Read for Tcp {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        loop {
            match self.0.read(buf) {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    return Err(e);
                }
                r => return r,
            }
        }
    }
}
impl embedded_io_async::Write for Tcp {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(buf)
    }
    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("usage: tls12test HOST PORT [wan HANDLE [SECONDS]]");
        std::process::exit(2);
    }
    let (host, port) = (&a[1], a[2].parse::<u16>().unwrap());
    let gui = a.get(3).map(|s| s == "gui").unwrap_or(false);
    let state = a.get(3).map(|s| s == "state").unwrap_or(false);
    let wan = gui || state || a.get(3).map(|s| s == "wan").unwrap_or(false);
    let tcp = TcpStream::connect((host.as_str(), port)).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut s = Tcp(tcp);
    let mut rbuf = vec![0u8; tls12::MAX_RECORD];
    let mut wbuf = vec![0u8; 1024];
    let mut scratch = vec![0u8; 1024];
    let mut rng = rand_core::OsRng;
    let t = Instant::now();
    let sni = if host.parse::<std::net::Ipv4Addr>().is_ok() { "" } else { host.as_str() };
    let r = embassy_futures::block_on(tls12::connect(&mut s, &mut rng, sni, &mut rbuf, &mut wbuf, &mut scratch));
    let (mut rd, mut wr, info) = match r {
        Ok(v) => v,
        Err(e) => {
            println!("handshake FAILED after {} ms: {e:?}", t.elapsed().as_millis());
            std::process::exit(1);
        }
    };
    println!("handshake OK in {} ms: {:?}, group {}", t.elapsed().as_millis(), info.suite, info.group);
    let mut buf = [0u8; 4096];
    if !wan {
        let req = format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        embassy_futures::block_on(wr.write_all(&mut s, req.as_bytes())).expect("write");
        let mut got = Vec::new();
        loop {
            match embassy_futures::block_on(rd.read(&mut s, &mut buf)) {
                Ok(0) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) => {
                    println!("read: {e:?}");
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&got);
        println!("{} bytes back; first line: {}", got.len(), text.lines().next().unwrap_or(""));
        return;
    }
    let handle = a.get(4).expect("handle");
    let secs: u64 = a.get(5).and_then(|v| v.parse().ok()).unwrap_or(20);
    s.0.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
    embassy_futures::block_on(wr.write_all(&mut s, format!("C0|wan validate handle={handle}\n").as_bytes())).expect("write");
    let (start, mut last_ping, mut seq, mut line) = (Instant::now(), Instant::now(), 1u32, Vec::new());
    let mut validated = false;
    while start.elapsed() < Duration::from_secs(secs) {
        if validated && last_ping.elapsed() >= Duration::from_secs(5) {
            embassy_futures::block_on(wr.write_all(&mut s, format!("C{seq}|ping\n").as_bytes())).expect("write");
            seq += 1;
            last_ping = Instant::now();
        }
        match embassy_futures::block_on(rd.read(&mut s, &mut buf)) {
            Ok(0) => {
                println!("{:5.1} s: radio closed the link", start.elapsed().as_secs_f32());
                return;
            }
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\n' {
                        let l = String::from_utf8_lossy(&line).to_string();
                        if l.starts_with('H') {
                            validated = true;
                            last_ping = Instant::now() - Duration::from_secs(5);
                            if state {
                                // Read-only: who is connected, which slices exist.
                                for c in ["sub client all", "slice list"] {
                                    let cmd = format!("C{seq}|{c}\n");
                                    embassy_futures::block_on(wr.write_all(&mut s, cmd.as_bytes())).expect("write");
                                    seq += 1;
                                }
                            }
                            if gui {
                                // The dial's opening (flex.rs, 'H'), all at once.
                                for c in [
                                    "client gui 6b6e6f62-6469-616c-2d74-657374746573",
                                    "client station KnobDialTest",
                                    "client set enforce_network_mtu=1 network_mtu=1380",
                                    "sub slice all",
                                    "sub client all",
                                    "slice list",
                                    "sub tx all",
                                    "sub pan all",
                                    "stream create type=remote_audio_rx compression=none",
                                    "stream create type=dax_tx",
                                ] {
                                    let cmd = format!("C{seq}|{c}\n");
                                    println!("        > {}", cmd.trim_end());
                                    if let Err(e) = embassy_futures::block_on(wr.write_all(&mut s, cmd.as_bytes())) {
                                        println!("        write failed: {e:?}");
                                        return;
                                    }
                                    seq += 1;
                                }
                            }
                        }
                        let short: String = l.chars().take(110).collect();
                        println!("{:5.1} s: {short}", start.elapsed().as_secs_f32());
                        line.clear();
                    } else {
                        line.push(b);
                    }
                }
            }
            Err(tls12::Error::Io) => {} // read time-out: nothing to read
            Err(e) => {
                println!("read: {e:?}");
                return;
            }
        }
    }
    println!("{secs} s up; link still open");
}
