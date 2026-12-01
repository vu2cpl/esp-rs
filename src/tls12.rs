//! A small TLS 1.2 client, for the Flex radio's SmartLink port.
//!
//! The 6600's public TLS port (4994) speaks TLS 1.2 only (it sends a
//! handshake-failure alert to a TLS 1.3 hello; `tools/flex/smartlink_probe.py`,
//! 2026-12-01), and `embedded-tls` is TLS 1.3 only. This client does just
//! what that link needs:
//!
//! - ECDHE key exchange on X25519 or P-256, with
//!   `TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256` (the radio's own first
//!   choice) or `TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256`;
//! - **no certificate check**, as FlexLib and AetherSDR do: the radio's
//!   certificate is self-signed. The `wan validate` handle, which only the
//!   SmartLink server hands out, is what admits us;
//! - no resumption, no renegotiation, no client certificate (an empty one
//!   is sent if the server asks).
//!
//! No allocator and no `std`; the record buffers are the caller's (PSRAM on
//! the dial). The same file is built on the Mac by `tools/tls12test` and run
//! against the radio there.
//!
//! [`Reader::read`] is safe to drop part-way (the session reads in a
//! `select` against timers): a record is collected whole in the reader's own
//! buffer, and decrypted only once it is complete.

use aead::{AeadInPlace, KeyInit};
use embedded_io_async::{Read, Write};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

const CHACHA: u16 = 0xCCA8;
const AES128: u16 = 0xC02F;
const X25519: u16 = 0x001D;
const P256: u16 = 0x0017;

const HANDSHAKE: u8 = 22;
const CCS: u8 = 20;
const ALERT: u8 = 21;
const APP: u8 = 23;

/// The largest record body TLS allows, plus room for the AEAD's expansion.
pub const MAX_RECORD: usize = 5 + 16_384 + 2_048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    /// The peer closed the connection (or sent `close_notify`).
    Closed,
    /// The peer sent this alert.
    Alert(u8),
    /// Something the protocol does not allow, or that this client does not do.
    Proto(&'static str),
    /// A record did not decrypt, or the server's Finished did not match.
    Crypto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suite {
    Chacha20Poly1305,
    Aes128Gcm,
}

/// One direction's keys.
#[derive(Clone)]
struct Dir {
    suite: Suite,
    key: [u8; 32],
    /// ChaCha: the 12-byte IV. AES-GCM: the 4-byte salt in the first 4.
    iv: [u8; 12],
    seq: u64,
}

impl Dir {
    fn nonce(&self, explicit: &[u8; 8]) -> [u8; 12] {
        let mut n = [0u8; 12];
        match self.suite {
            Suite::Chacha20Poly1305 => {
                n = self.iv;
                for (a, b) in n[4..].iter_mut().zip(self.seq.to_be_bytes()) {
                    *a ^= b;
                }
            }
            Suite::Aes128Gcm => {
                n[..4].copy_from_slice(&self.iv[..4]);
                n[4..].copy_from_slice(explicit);
            }
        }
        n
    }

    fn aad(&self, ctype: u8, len: usize) -> [u8; 13] {
        let mut a = [0u8; 13];
        a[..8].copy_from_slice(&self.seq.to_be_bytes());
        a[8] = ctype;
        a[9] = 3;
        a[10] = 3;
        a[11..].copy_from_slice(&(len as u16).to_be_bytes());
        a
    }

    fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> Result<[u8; 16], Error> {
        let tag = match self.suite {
            Suite::Chacha20Poly1305 => chacha20poly1305::ChaCha20Poly1305::new_from_slice(&self.key)
                .map_err(|_| Error::Crypto)?
                .encrypt_in_place_detached(nonce.into(), aad, data),
            Suite::Aes128Gcm => aes_gcm::Aes128Gcm::new_from_slice(&self.key[..16])
                .map_err(|_| Error::Crypto)?
                .encrypt_in_place_detached(nonce.into(), aad, data),
        }
        .map_err(|_| Error::Crypto)?;
        let mut t = [0u8; 16];
        t.copy_from_slice(&tag);
        Ok(t)
    }

    fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8]) -> Result<(), Error> {
        match self.suite {
            Suite::Chacha20Poly1305 => chacha20poly1305::ChaCha20Poly1305::new_from_slice(&self.key)
                .map_err(|_| Error::Crypto)?
                .decrypt_in_place_detached(nonce.into(), aad, data, tag.into()),
            Suite::Aes128Gcm => aes_gcm::Aes128Gcm::new_from_slice(&self.key[..16])
                .map_err(|_| Error::Crypto)?
                .decrypt_in_place_detached(nonce.into(), aad, data, tag.into()),
        }
        .map_err(|_| Error::Crypto)
    }
}

/// The reading half: collects records, decrypts them, hands out the
/// application data.
pub struct Reader<'b> {
    buf: &'b mut [u8],
    /// Bytes of the record being collected that have arrived.
    have: usize,
    /// Its full length with the header (0 = header not complete yet).
    need: usize,
    /// Decrypted data not yet handed out: `buf[pos..end]`.
    pos: usize,
    end: usize,
    keys: Option<Dir>,
    closed: bool,
}

impl<'b> Reader<'b> {
    fn new(buf: &'b mut [u8]) -> Self {
        Reader { buf, have: 0, need: 0, pos: 0, end: 0, keys: None, closed: false }
    }

    /// The next whole record: its type and where its (decrypted) body is in
    /// `buf`. Safe to drop part-way.
    async fn record<R: Read>(&mut self, r: &mut R) -> Result<(u8, usize, usize), Error> {
        loop {
            if self.need != 0 && self.have == self.need {
                let ctype = self.buf[0];
                let len = self.need - 5;
                (self.have, self.need) = (0, 0);
                let Some(k) = self.keys.as_mut() else {
                    return Ok((ctype, 5, 5 + len));
                };
                // CCS is never encrypted.
                if ctype == CCS {
                    return Ok((ctype, 5, 5 + len));
                }
                let (start, ct_len) = match k.suite {
                    Suite::Chacha20Poly1305 => (5, len.checked_sub(16).ok_or(Error::Crypto)?),
                    Suite::Aes128Gcm => (13, len.checked_sub(24).ok_or(Error::Crypto)?),
                };
                let mut explicit = [0u8; 8];
                if k.suite == Suite::Aes128Gcm {
                    explicit.copy_from_slice(&self.buf[5..13]);
                }
                let nonce = k.nonce(&explicit);
                let aad = k.aad(ctype, ct_len);
                let (body, tag) = self.buf[start..start + ct_len + 16].split_at_mut(ct_len);
                k.open(&nonce, &aad, body, tag)?;
                k.seq += 1;
                return Ok((ctype, start, start + ct_len));
            }
            let target = if self.have < 5 { 5 } else { self.need };
            let n = r.read(&mut self.buf[self.have..target]).await.map_err(|_| Error::Io)?;
            if n == 0 {
                return Err(Error::Closed);
            }
            self.have += n;
            if self.have == 5 && self.need == 0 {
                let len = u16::from_be_bytes([self.buf[3], self.buf[4]]) as usize;
                if 5 + len > self.buf.len() {
                    return Err(Error::Proto("record too long"));
                }
                self.need = 5 + len;
                if len == 0 {
                    continue;
                }
            }
        }
    }

    /// Application data into `out`: 0 = the peer closed. Safe to drop
    /// part-way.
    pub async fn read<R: Read>(&mut self, r: &mut R, out: &mut [u8]) -> Result<usize, Error> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos < self.end {
                let n = out.len().min(self.end - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.closed {
                return Ok(0);
            }
            match self.record(r).await {
                Ok((APP, a, b)) => {
                    // The next record is collected from the start of `buf`:
                    // hand this one out of its place first (it is only
                    // overwritten once all of it has gone).
                    (self.pos, self.end) = (a, b);
                }
                Ok((ALERT, a, b)) => {
                    if b - a >= 2 && self.buf[a + 1] != 0 {
                        return Err(Error::Alert(self.buf[a + 1]));
                    }
                    self.closed = true;
                }
                // A HelloRequest (renegotiation) or anything else: ignored.
                Ok(_) => {}
                Err(Error::Closed) => {
                    self.closed = true;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// The writing half.
pub struct Writer<'b> {
    buf: &'b mut [u8],
    keys: Option<Dir>,
}

impl<'b> Writer<'b> {
    /// Build one record of type `ctype` around `data` in `buf`; its length.
    fn seal(&mut self, ctype: u8, data: &[u8]) -> Result<usize, Error> {
        let Some(k) = self.keys.as_mut() else {
            self.buf[..5].copy_from_slice(&[ctype, 3, 3, 0, 0]);
            self.buf[3..5].copy_from_slice(&(data.len() as u16).to_be_bytes());
            self.buf[5..5 + data.len()].copy_from_slice(data);
            return Ok(5 + data.len());
        };
        let explicit = k.seq.to_be_bytes();
        let start = if k.suite == Suite::Aes128Gcm { 13 } else { 5 };
        let len = start - 5 + data.len() + 16;
        self.buf[..5].copy_from_slice(&[ctype, 3, 3, 0, 0]);
        self.buf[3..5].copy_from_slice(&(len as u16).to_be_bytes());
        if start == 13 {
            self.buf[5..13].copy_from_slice(&explicit);
        }
        self.buf[start..start + data.len()].copy_from_slice(data);
        let nonce = k.nonce(&explicit);
        let aad = k.aad(ctype, data.len());
        let tag = k.seal(&nonce, &aad, &mut self.buf[start..start + data.len()])?;
        self.buf[start + data.len()..start + data.len() + 16].copy_from_slice(&tag);
        k.seq += 1;
        Ok(5 + len)
    }

    /// The most application data one record of `buf` carries.
    fn room(&self) -> usize {
        (self.buf.len() - 5 - 8 - 16).min(16_384)
    }

    /// Send all of `data` (as one or more records) and flush.
    pub async fn write_all<W: Write>(&mut self, w: &mut W, data: &[u8]) -> Result<(), Error> {
        let room = self.room();
        for chunk in data.chunks(room) {
            let n = self.seal(APP, chunk)?;
            w.write_all(&self.buf[..n]).await.map_err(|_| Error::Io)?;
        }
        w.flush().await.map_err(|_| Error::Io)
    }

    async fn send<W: Write>(&mut self, w: &mut W, ctype: u8, data: &[u8]) -> Result<(), Error> {
        let n = self.seal(ctype, data)?;
        w.write_all(&self.buf[..n]).await.map_err(|_| Error::Io)?;
        w.flush().await.map_err(|_| Error::Io)
    }
}

type HmacSha256 = Hmac<Sha256>;

/// TLS 1.2's PRF with SHA-256: `out` = P_SHA256(secret, label + seed).
fn prf(secret: &[u8], label: &[u8], seeds: [&[u8]; 2], out: &mut [u8]) {
    let mac = || <HmacSha256 as Mac>::new_from_slice(secret).expect("any key length");
    // A(1) = HMAC(secret, label + seed)
    let mut m = mac();
    m.update(label);
    m.update(seeds[0]);
    m.update(seeds[1]);
    let mut a: [u8; 32] = m.finalize().into_bytes().into();
    let mut done = 0;
    while done < out.len() {
        let mut m = mac();
        m.update(&a);
        m.update(label);
        m.update(seeds[0]);
        m.update(seeds[1]);
        let block: [u8; 32] = m.finalize().into_bytes().into();
        let n = (out.len() - done).min(32);
        out[done..done + n].copy_from_slice(&block[..n]);
        done += n;
        let mut m = mac();
        m.update(&a);
        a = m.finalize().into_bytes().into();
    }
}

/// Collects handshake messages out of records (they may be split across
/// records or several to a record), hashing every byte for the Finished
/// check and keeping the bodies of the few messages this client reads.
struct Hs<'h> {
    hdr: [u8; 4],
    hdr_have: usize,
    body_len: usize,
    body_have: usize,
    keep: bool,
    store: &'h mut [u8],
}

impl<'h> Hs<'h> {
    /// Feed record bytes; `f(type, body)` for each complete message (body
    /// empty when it was not kept).
    fn feed(&mut self, mut data: &[u8], hash: &mut Sha256, f: &mut impl FnMut(u8, &[u8]) -> Result<(), Error>) -> Result<(), Error> {
        while !data.is_empty() {
            if self.hdr_have < 4 {
                let n = (4 - self.hdr_have).min(data.len());
                self.hdr[self.hdr_have..self.hdr_have + n].copy_from_slice(&data[..n]);
                hash.update(&data[..n]);
                self.hdr_have += n;
                data = &data[n..];
                if self.hdr_have == 4 {
                    self.body_len = u32::from_be_bytes([0, self.hdr[1], self.hdr[2], self.hdr[3]]) as usize;
                    self.body_have = 0;
                    // ServerHello, ServerKeyExchange, CertificateRequest,
                    // Finished: the rest (the certificate) is only hashed.
                    self.keep = matches!(self.hdr[0], 2 | 12 | 13 | 20) && self.body_len <= self.store.len();
                } else {
                    continue;
                }
            }
            let n = (self.body_len - self.body_have).min(data.len());
            hash.update(&data[..n]);
            if self.keep {
                self.store[self.body_have..self.body_have + n].copy_from_slice(&data[..n]);
            }
            self.body_have += n;
            data = &data[n..];
            if self.body_have == self.body_len {
                let t = self.hdr[0];
                let body = if self.keep { &self.store[..self.body_len] } else { &[][..] };
                if !self.keep && matches!(t, 2 | 12 | 20) {
                    return Err(Error::Proto("handshake message too long"));
                }
                f(t, body)?;
                self.hdr_have = 0;
            }
        }
        Ok(())
    }
}

/// What the handshake learnt, for the log.
#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub suite: Suite,
    /// 29 = X25519, 23 = P-256.
    pub group: u16,
}

enum Secret {
    X(x25519_dalek::StaticSecret),
    P(p256::ecdh::EphemeralSecret),
}

/// Do the handshake on `s` (the whole TCP connection, before it is split).
/// `rbuf` holds a whole incoming record ([`MAX_RECORD`] bytes is always
/// enough), `wbuf` an outgoing one (1 KB is plenty for commands), `scratch`
/// the handshake messages read (1 KB). `server_name` is sent as SNI unless
/// empty (the radio is reached by address: leave it empty).
pub async fn connect<'b, S: Read + Write, R: rand_core::RngCore + rand_core::CryptoRng>(
    s: &mut S,
    rng: &mut R,
    server_name: &str,
    rbuf: &'b mut [u8],
    wbuf: &'b mut [u8],
    scratch: &mut [u8],
) -> Result<(Reader<'b>, Writer<'b>, Info), Error> {
    let mut rd = Reader::new(rbuf);
    let mut wr = Writer { buf: wbuf, keys: None };
    let mut hash = Sha256::new();

    // ---- ClientHello
    let mut cr = [0u8; 32];
    rng.fill_bytes(&mut cr);
    let mut h = [0u8; 256];
    let mut n = 0;
    let mut put = |b: &[u8], n: &mut usize| {
        h[*n..*n + b.len()].copy_from_slice(b);
        *n += b.len();
    };
    put(&[1, 0, 0, 0, 3, 3], &mut n);
    put(&cr, &mut n);
    put(&[0], &mut n); // no session id
    put(&[0, 4], &mut n);
    put(&CHACHA.to_be_bytes(), &mut n);
    put(&AES128.to_be_bytes(), &mut n);
    put(&[1, 0], &mut n); // no compression
    let ext_at = n;
    put(&[0, 0], &mut n);
    if !server_name.is_empty() && server_name.len() < 128 {
        let l = server_name.len() as u16;
        put(&[0, 0], &mut n);
        put(&(l + 5).to_be_bytes(), &mut n);
        put(&(l + 3).to_be_bytes(), &mut n);
        put(&[0], &mut n);
        put(&l.to_be_bytes(), &mut n);
        put(server_name.as_bytes(), &mut n);
    }
    // supported_groups: X25519, P-256
    put(&[0, 0x0a, 0, 6, 0, 4], &mut n);
    put(&X25519.to_be_bytes(), &mut n);
    put(&P256.to_be_bytes(), &mut n);
    // ec_point_formats: uncompressed
    put(&[0, 0x0b, 0, 2, 1, 0], &mut n);
    // signature_algorithms (nothing is checked; the server needs one it has)
    let algs: [u16; 8] = [0x0804, 0x0401, 0x0805, 0x0501, 0x0806, 0x0601, 0x0403, 0x0201];
    put(&[0, 0x0d, 0, 18, 0, 16], &mut n);
    for a in algs {
        put(&a.to_be_bytes(), &mut n);
    }
    // renegotiation_info (empty: a first handshake)
    put(&[0xff, 0x01, 0, 1, 0], &mut n);
    let ext_len = (n - ext_at - 2) as u16;
    h[ext_at..ext_at + 2].copy_from_slice(&ext_len.to_be_bytes());
    let body = (n - 4) as u32;
    h[1..4].copy_from_slice(&body.to_be_bytes()[1..]);
    hash.update(&h[..n]);
    wr.send(s, HANDSHAKE, &h[..n]).await?;

    // ---- ServerHello .. ServerHelloDone
    let mut sr = [0u8; 32];
    let mut suite = None;
    let mut group = 0u16;
    let mut peer = [0u8; 65];
    let mut peer_len = 0usize;
    let mut cert_req = false;
    let mut done = false;
    let mut hs = Hs { hdr: [0; 4], hdr_have: 0, body_len: 0, body_have: 0, keep: false, store: scratch };
    while !done {
        let (t, a, b) = rd.record(s).await?;
        match t {
            HANDSHAKE => {
                let data = &rd.buf[a..b];
                let mut f = |t: u8, body: &[u8]| -> Result<(), Error> {
                    match t {
                        2 => {
                            if body.len() < 38 || body[0] != 3 || body[1] != 3 {
                                return Err(Error::Proto("server is not TLS 1.2"));
                            }
                            sr.copy_from_slice(&body[2..34]);
                            let sid = body[34] as usize;
                            let at = 35 + sid;
                            if body.len() < at + 3 {
                                return Err(Error::Proto("short ServerHello"));
                            }
                            suite = Some(match u16::from_be_bytes([body[at], body[at + 1]]) {
                                CHACHA => Suite::Chacha20Poly1305,
                                AES128 => Suite::Aes128Gcm,
                                _ => return Err(Error::Proto("server chose a suite not offered")),
                            });
                        }
                        12 => {
                            if body.len() < 4 || body[0] != 3 {
                                return Err(Error::Proto("ServerKeyExchange is not a named curve"));
                            }
                            group = u16::from_be_bytes([body[1], body[2]]);
                            let l = body[3] as usize;
                            if body.len() < 4 + l || l > peer.len() {
                                return Err(Error::Proto("bad ServerKeyExchange"));
                            }
                            peer[..l].copy_from_slice(&body[4..4 + l]);
                            peer_len = l;
                        }
                        13 => cert_req = true,
                        14 => done = true,
                        _ => {}
                    }
                    Ok(())
                };
                hs.feed(data, &mut hash, &mut f)?;
            }
            ALERT => return Err(Error::Alert(if b - a >= 2 { rd.buf[a + 1] } else { 0 })),
            _ => return Err(Error::Proto("unexpected record in the handshake")),
        }
    }
    let suite = suite.ok_or(Error::Proto("no ServerHello"))?;
    if peer_len == 0 {
        return Err(Error::Proto("no ServerKeyExchange (not ECDHE)"));
    }

    // ---- our key share and the shared secret
    let mut pms = [0u8; 32];
    let mut ours = [0u8; 65];
    let ours_len;
    let secret = match group {
        X25519 => Secret::X(x25519_dalek::StaticSecret::random_from_rng(&mut *rng)),
        P256 => Secret::P(p256::ecdh::EphemeralSecret::random(&mut *rng)),
        _ => return Err(Error::Proto("server chose a curve not offered")),
    };
    match &secret {
        Secret::X(k) => {
            if peer_len != 32 {
                return Err(Error::Proto("bad X25519 key"));
            }
            let mut p = [0u8; 32];
            p.copy_from_slice(&peer[..32]);
            ours[..32].copy_from_slice(x25519_dalek::PublicKey::from(k).as_bytes());
            ours_len = 32;
            pms.copy_from_slice(k.diffie_hellman(&x25519_dalek::PublicKey::from(p)).as_bytes());
        }
        Secret::P(k) => {
            use p256::elliptic_curve::sec1::ToEncodedPoint;
            let their = p256::PublicKey::from_sec1_bytes(&peer[..peer_len]).map_err(|_| Error::Proto("bad P-256 key"))?;
            let pt = k.public_key().to_encoded_point(false);
            ours[..65].copy_from_slice(pt.as_bytes());
            ours_len = 65;
            pms.copy_from_slice(k.diffie_hellman(&their).raw_secret_bytes());
        }
    }
    drop(secret);

    // ---- (empty Certificate,) ClientKeyExchange, ChangeCipherSpec, Finished
    if cert_req {
        let m = [11, 0, 0, 3, 0, 0, 0];
        hash.update(&m);
        wr.send(s, HANDSHAKE, &m).await?;
    }
    let mut cke = [0u8; 70];
    cke[0] = 16;
    cke[1..4].copy_from_slice(&((ours_len + 1) as u32).to_be_bytes()[1..]);
    cke[4] = ours_len as u8;
    cke[5..5 + ours_len].copy_from_slice(&ours[..ours_len]);
    let cke = &cke[..5 + ours_len];
    hash.update(cke);
    wr.send(s, HANDSHAKE, cke).await?;

    let mut ms = [0u8; 48];
    prf(&pms, b"master secret", [&cr, &sr], &mut ms);
    let mut kb = [0u8; 88];
    let (kl, il) = match suite {
        Suite::Chacha20Poly1305 => (32, 12),
        Suite::Aes128Gcm => (16, 4),
    };
    prf(&ms, b"key expansion", [&sr, &cr], &mut kb[..2 * (kl + il)]);
    let dir = |key: &[u8], iv: &[u8]| {
        let mut d = Dir { suite, key: [0; 32], iv: [0; 12], seq: 0 };
        d.key[..kl].copy_from_slice(key);
        d.iv[..il].copy_from_slice(iv);
        d
    };
    let client = dir(&kb[..kl], &kb[2 * kl..2 * kl + il]);
    let server = dir(&kb[kl..2 * kl], &kb[2 * kl + il..2 * (kl + il)]);

    wr.send(s, CCS, &[1]).await?;
    wr.keys = Some(client);
    let mut fin = [20u8, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let th: [u8; 32] = hash.clone().finalize().into();
    prf(&ms, b"client finished", [&th, &[]], &mut fin[4..]);
    hash.update(&fin);
    wr.send(s, HANDSHAKE, &fin).await?;

    // ---- the server's ChangeCipherSpec and Finished
    let mut want = [0u8; 12];
    let th: [u8; 32] = hash.clone().finalize().into();
    prf(&ms, b"server finished", [&th, &[]], &mut want);
    loop {
        let (t, a, b) = rd.record(s).await?;
        match t {
            CCS => rd.keys = Some(server.clone()),
            HANDSHAKE if rd.keys.is_some() => {
                let m = &rd.buf[a..b];
                if m.len() != 16 || m[0] != 20 || m[4..] != want {
                    return Err(Error::Crypto);
                }
                break;
            }
            // A NewSessionTicket before the CCS: we offered no tickets, but
            // ignore one.
            HANDSHAKE => {}
            ALERT => return Err(Error::Alert(if b - a >= 2 { rd.buf[a + 1] } else { 0 })),
            _ => return Err(Error::Proto("unexpected record after our Finished")),
        }
    }
    ms.fill(0);
    pms.fill(0);
    Ok((rd, wr, Info { suite, group }))
}
