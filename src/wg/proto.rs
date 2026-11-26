//! WireGuard's protocol, initiator side only (the dial always calls the
//! server): the handshake (Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s, as in the
//! WireGuard paper, section 5.4) and the transport messages.
//!
//! No chip code here: the same file is built on the Mac and tested against
//! boringtun (Cloudflare's WireGuard) as the responder (`tools/wgtest`).

use blake2::{Blake2s256, Blake2sMac, Digest, digest::{Mac, consts::U16}};
use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce, Tag, aead::AeadInPlace};
use hmac::SimpleHmac;
use x25519_dalek::{PublicKey, StaticSecret};

const CONSTRUCTION: &[u8] = b"Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s";
const IDENTIFIER: &[u8] = b"WireGuard v1 zx2c4 Jason@zx2c4.com";
const LABEL_MAC1: &[u8] = b"mac1----";

pub const INIT_LEN: usize = 148;
pub const RESP_LEN: usize = 92;
/// A transport message's header (type, receiver, counter) and tag.
pub const DATA_HEAD: usize = 16;
pub const TAG: usize = 16;

pub const TYPE_INIT: u8 = 1;
pub const TYPE_RESP: u8 = 2;
pub const TYPE_COOKIE: u8 = 3;
pub const TYPE_DATA: u8 = 4;

/// The keys from the peer's configuration.
#[derive(Clone)]
pub struct Keys {
    /// This end's private key.
    pub private: [u8; 32],
    /// The server's public key.
    pub peer: [u8; 32],
    /// The preshared key (all zero = none, as WireGuard itself treats it).
    pub psk: [u8; 32],
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut d = Blake2s256::new();
    for p in parts {
        d.update(p);
    }
    d.finalize().into()
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <SimpleHmac<Blake2s256> as KeyInit>::new_from_slice(key).expect("any key length");
    for p in parts {
        Mac::update(&mut m, p);
    }
    m.finalize().into_bytes().into()
}

/// WireGuard's KDF (HKDF with HMAC-BLAKE2s): N outputs.
fn kdf<const N: usize>(c: &[u8; 32], input: &[u8]) -> [[u8; 32]; N] {
    let t0 = hmac(c, &[input]);
    let mut out = [[0u8; 32]; N];
    let mut prev: [u8; 32] = [0; 32];
    for (i, o) in out.iter_mut().enumerate() {
        let n = [i as u8 + 1];
        prev = if i == 0 { hmac(&t0, &[&n]) } else { hmac(&t0, &[&prev, &n]) };
        *o = prev;
    }
    out
}

/// Keyed BLAKE2s with a 16-byte output (the MACs on handshake messages).
fn mac16(key: &[u8; 32], data: &[u8]) -> [u8; 16] {
    let mut m = <Blake2sMac<U16> as KeyInit>::new_from_slice(key).expect("32-byte key");
    Mac::update(&mut m, data);
    m.finalize().into_bytes().into()
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_le_bytes());
    n
}

/// Encrypt `buf[..len]` in place; the tag goes at `buf[len..len + 16]`.
fn seal(key: &[u8; 32], counter: u64, aad: &[u8], buf: &mut [u8], len: usize) {
    let tag = ChaCha20Poly1305::new(Key::from_slice(key))
        .encrypt_in_place_detached(Nonce::from_slice(&nonce(counter)), aad, &mut buf[..len])
        .expect("length within limits");
    buf[len..len + TAG].copy_from_slice(&tag);
}

/// Decrypt `buf` (ciphertext then tag) in place; the plaintext's length.
fn open(key: &[u8; 32], counter: u64, aad: &[u8], buf: &mut [u8]) -> Option<usize> {
    let len = buf.len().checked_sub(TAG)?;
    let (data, tag) = buf.split_at_mut(len);
    ChaCha20Poly1305::new(Key::from_slice(key))
        .decrypt_in_place_detached(Nonce::from_slice(&nonce(counter)), aad, data, Tag::from_slice(tag))
        .ok()?;
    Some(len)
}

fn dh(private: &[u8; 32], public: &[u8; 32]) -> [u8; 32] {
    *StaticSecret::from(*private).diffie_hellman(&PublicKey::from(*public)).as_bytes()
}

pub fn public_of(private: &[u8; 32]) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from(*private)).to_bytes()
}

/// A handshake sent, its response awaited.
#[derive(Clone)]
pub struct Pending {
    pub local_idx: u32,
    e_private: [u8; 32],
    c: [u8; 32],
    h: [u8; 32],
}

/// Build a handshake initiation into `out`. `ephemeral` is 32 random bytes;
/// `tai64n` the current time (it must grow from one handshake to the next:
/// the server drops an initiation older than the last it accepted).
pub fn initiation(keys: &Keys, local_idx: u32, ephemeral: [u8; 32], tai64n: [u8; 12], out: &mut [u8; INIT_LEN]) -> Pending {
    let mut c = hash(&[CONSTRUCTION]);
    let mut h = hash(&[&c, IDENTIFIER]);
    h = hash(&[&h, &keys.peer]);
    let e_pub = public_of(&ephemeral);
    [c] = kdf(&c, &e_pub);
    h = hash(&[&h, &e_pub]);
    let [c2, k] = kdf(&c, &dh(&ephemeral, &keys.peer));
    c = c2;
    out.fill(0);
    out[0] = TYPE_INIT;
    out[4..8].copy_from_slice(&local_idx.to_le_bytes());
    out[8..40].copy_from_slice(&e_pub);
    out[40..72].copy_from_slice(&public_of(&keys.private));
    seal(&k, 0, &h, &mut out[40..88], 32);
    h = hash(&[&h, &out[40..88]]);
    let [c3, k] = kdf(&c, &dh(&keys.private, &keys.peer));
    c = c3;
    out[88..100].copy_from_slice(&tai64n);
    seal(&k, 0, &h, &mut out[88..116], 12);
    h = hash(&[&h, &out[88..116]]);
    let mac1 = mac16(&hash(&[LABEL_MAC1, &keys.peer]), &out[..116]);
    out[116..132].copy_from_slice(&mac1);
    // mac2 stays zero: only needed when the server is under load and has
    // sent a cookie.
    Pending { local_idx, e_private: ephemeral, c, h }
}

/// A working session: the keys each way and the counters.
#[derive(Clone)]
pub struct Session {
    pub local_idx: u32,
    pub remote_idx: u32,
    send: [u8; 32],
    recv: [u8; 32],
    pub sent: u64,
    replay: Replay,
}

/// The server's handshake response: the session, if it is the answer to
/// `p` and checks out.
pub fn response(keys: &Keys, p: &Pending, msg: &[u8]) -> Option<Session> {
    if msg.len() != RESP_LEN || msg[0] != TYPE_RESP {
        return None;
    }
    let remote_idx = u32::from_le_bytes(msg[4..8].try_into().ok()?);
    let receiver = u32::from_le_bytes(msg[8..12].try_into().ok()?);
    if receiver != p.local_idx {
        return None;
    }
    // Its mac1 proves it was meant for us.
    let mac1 = mac16(&hash(&[LABEL_MAC1, &public_of(&keys.private)]), &msg[..60]);
    if mac1 != msg[60..76] {
        return None;
    }
    let e_r: [u8; 32] = msg[12..44].try_into().ok()?;
    let [mut c] = kdf(&p.c, &e_r);
    let mut h = hash(&[&p.h, &e_r]);
    [c] = kdf(&c, &dh(&p.e_private, &e_r));
    [c] = kdf(&c, &dh(&keys.private, &e_r));
    let [c2, tau, k] = kdf(&c, &keys.psk);
    c = c2;
    h = hash(&[&h, &tau]);
    let mut empty = [0u8; TAG];
    empty.copy_from_slice(&msg[44..60]);
    open(&k, 0, &h, &mut empty)?;
    let [send, recv] = kdf(&c, &[]);
    Some(Session { local_idx: p.local_idx, remote_idx, send, recv, sent: 0, replay: Replay::default() })
}

impl Session {
    /// Wrap an IP packet: `buf[DATA_HEAD..DATA_HEAD + len]` holds it, `buf`
    /// has room for padding and the tag. Returns the message's length.
    /// `len` 0 = a keepalive.
    pub fn seal(&mut self, buf: &mut [u8], len: usize) -> Option<usize> {
        let padded = len.next_multiple_of(16);
        if DATA_HEAD + padded + TAG > buf.len() {
            return None;
        }
        buf[DATA_HEAD + len..DATA_HEAD + padded].fill(0);
        let n = self.sent;
        self.sent += 1;
        buf[..4].copy_from_slice(&[TYPE_DATA, 0, 0, 0]);
        buf[4..8].copy_from_slice(&self.remote_idx.to_le_bytes());
        buf[8..16].copy_from_slice(&n.to_le_bytes());
        seal(&self.send, n, &[], &mut buf[DATA_HEAD..], padded);
        Some(DATA_HEAD + padded + TAG)
    }

    /// Unwrap a transport message addressed to this session. The packet is
    /// `msg[DATA_HEAD..DATA_HEAD + n]` (with any padding: the IP header's
    /// length says where the packet ends); `Some(0)` is a keepalive.
    pub fn open(&mut self, msg: &mut [u8]) -> Option<usize> {
        if msg.len() < DATA_HEAD + TAG || msg[0] != TYPE_DATA {
            return None;
        }
        let n = u64::from_le_bytes(msg[8..16].try_into().ok()?);
        if !self.replay.fresh(n) {
            return None;
        }
        let len = open(&self.recv, n, &[], &mut msg[DATA_HEAD..])?;
        self.replay.mark(n);
        Some(len)
    }
}

/// The receiver index a transport or response message is for.
pub fn receiver_of(msg: &[u8]) -> Option<u32> {
    match msg.first()? {
        &TYPE_DATA if msg.len() >= DATA_HEAD + TAG => Some(u32::from_le_bytes(msg[4..8].try_into().ok()?)),
        &TYPE_RESP if msg.len() == RESP_LEN => Some(u32::from_le_bytes(msg[8..12].try_into().ok()?)),
        _ => None,
    }
}

/// Counters seen lately: a 64-packet window (WireGuard keeps a larger one;
/// a smaller one only drops packets that arrive very late).
#[derive(Clone, Default)]
struct Replay {
    top: u64,
    bits: u64,
    any: bool,
}

impl Replay {
    fn fresh(&self, n: u64) -> bool {
        if !self.any || n > self.top {
            return true;
        }
        let back = self.top - n;
        back < 64 && self.bits & (1 << back) == 0
    }

    fn mark(&mut self, n: u64) {
        if !self.any {
            (self.any, self.top, self.bits) = (true, n, 1);
        } else if n > self.top {
            let shift = n - self.top;
            self.bits = if shift >= 64 { 0 } else { self.bits << shift };
            self.bits |= 1;
            self.top = n;
        } else {
            self.bits |= 1 << (self.top - n);
        }
    }
}

/// A key as WireGuard configs write it (base64, 32 bytes).
pub fn key_from_base64(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    let mut out = [0u8; 32];
    let (mut acc, mut bits, mut n) = (0u32, 0u32, 0usize);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if n == 32 {
                return None;
            }
            out[n] = (acc >> bits) as u8;
            n += 1;
        }
    }
    (n == 32).then_some(out)
}

/// TAI64N for a Unix time: 2^62 + 10 + seconds, then nanoseconds, big-endian.
pub fn tai64n(unix_secs: u64, nanos: u32) -> [u8; 12] {
    let mut t = [0u8; 12];
    t[..8].copy_from_slice(&(0x4000_0000_0000_000a_u64 + unix_secs).to_be_bytes());
    t[8..].copy_from_slice(&nanos.to_be_bytes());
    t
}
