//! The dial's WireGuard initiator (src/wg/proto.rs, built here unchanged)
//! against boringtun as the server: handshake, keepalive, packets both
//! ways, replay refusal, preshared key on and off.

#[path = "../../../src/wg/proto.rs"]
mod proto;

use boringtun::noise::{Tunn, TunnResult};
use rand_core::{OsRng, RngCore};
use x25519_dalek::{PublicKey, StaticSecret};

fn key() -> [u8; 32] {
    let mut k = [0u8; 32];
    OsRng.fill_bytes(&mut k);
    k
}

/// A small IPv4/UDP packet from 192.168.4.20 to 192.168.1.10.
fn ip_packet(payload: &[u8]) -> Vec<u8> {
    let total = 20 + 8 + payload.len();
    let mut p = vec![0u8; total];
    p[0] = 0x45;
    p[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    p[8] = 64;
    p[9] = 17;
    p[12..16].copy_from_slice(&[192, 168, 4, 20]);
    p[16..20].copy_from_slice(&[192, 168, 1, 10]);
    let mut sum = 0u32;
    for i in (0..20).step_by(2) {
        sum += u16::from_be_bytes([p[i], p[i + 1]]) as u32;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    p[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    p[20..22].copy_from_slice(&4993u16.to_be_bytes());
    p[22..24].copy_from_slice(&4993u16.to_be_bytes());
    p[24..26].copy_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    p[28..].copy_from_slice(payload);
    p
}

fn run(with_psk: bool) {
    let dial_priv = key();
    let server_priv = key();
    let psk = if with_psk { key() } else { [0u8; 32] };
    let keys = proto::Keys { private: dial_priv, peer: proto::public_of(&server_priv), psk };
    let mut server = Tunn::new(
        StaticSecret::from(server_priv),
        PublicKey::from(proto::public_of(&dial_priv)),
        with_psk.then_some(psk),
        None,
        7,
        None,
    );
    let mut sbuf = vec![0u8; 2048];

    // Handshake.
    let mut init = [0u8; proto::INIT_LEN];
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    let pending = proto::initiation(&keys, 0x1234_5678, key(), proto::tai64n(now.as_secs(), now.subsec_nanos()), &mut init);
    let resp = match server.decapsulate(None, &init, &mut sbuf) {
        TunnResult::WriteToNetwork(r) => r.to_vec(),
        other => panic!("server did not answer the initiation: {other:?}"),
    };
    assert_eq!(resp.len(), proto::RESP_LEN, "response length");
    assert_eq!(proto::receiver_of(&resp), Some(0x1234_5678));
    let mut s = proto::response(&keys, &pending, &resp).expect("dial accepts the response");
    println!("  handshake ok (psk {with_psk})");

    // The dial confirms with a keepalive, as WireGuard requires.
    let mut buf = vec![0u8; 2048];
    let n = s.seal(&mut buf, 0).unwrap();
    match server.decapsulate(None, &buf[..n], &mut sbuf) {
        TunnResult::Done => {}
        other => panic!("server refused the keepalive: {other:?}"),
    }
    // Anything the server queued during the handshake.
    while let TunnResult::WriteToNetwork(_) = server.decapsulate(None, &[], &mut sbuf) {}

    // Dial -> server: sizes across the padding steps up to a full MTU.
    for len in [1usize, 15, 16, 17, 100, 1000, 1392] {
        let pkt = ip_packet(&vec![0xa5; len]);
        buf[proto::DATA_HEAD..proto::DATA_HEAD + pkt.len()].copy_from_slice(&pkt);
        let n = s.seal(&mut buf, pkt.len()).unwrap();
        match server.decapsulate(None, &buf[..n], &mut sbuf) {
            TunnResult::WriteToTunnelV4(got, _) => assert_eq!(got, &pkt[..], "dial->server packet of {len}"),
            other => panic!("dial->server {len} B: {other:?}"),
        }
    }
    println!("  dial -> server packets ok");

    // Server -> dial.
    let mut last = Vec::new();
    for len in [1usize, 16, 33, 700, 1392] {
        let pkt = ip_packet(&vec![0x3c; len]);
        let msg = match server.encapsulate(&pkt, &mut sbuf) {
            TunnResult::WriteToNetwork(m) => m.to_vec(),
            other => panic!("server encapsulate: {other:?}"),
        };
        assert_eq!(proto::receiver_of(&msg), Some(0x1234_5678));
        let mut m = msg.clone();
        let n = s.open(&mut m).expect("dial opens the server's packet");
        assert!(n >= pkt.len() && m[proto::DATA_HEAD..proto::DATA_HEAD + pkt.len()] == pkt[..], "server->dial {len}");
        last = msg;
    }
    println!("  server -> dial packets ok");

    // A replayed message is refused.
    let mut again = last.clone();
    assert!(s.open(&mut again).is_none(), "replay must be refused");
    // A damaged one too.
    let pkt = ip_packet(b"x");
    let mut msg = match server.encapsulate(&pkt, &mut sbuf) {
        TunnResult::WriteToNetwork(m) => m.to_vec(),
        other => panic!("{other:?}"),
    };
    msg[20] ^= 1;
    assert!(s.open(&mut msg).is_none(), "damaged message must be refused");
    println!("  replay and damage refused");

    // A wrong server key: the response must not be accepted.
    let wrong = proto::Keys { private: dial_priv, peer: proto::public_of(&key()), psk };
    let mut init = [0u8; proto::INIT_LEN];
    let p2 = proto::initiation(&wrong, 9, key(), proto::tai64n(now.as_secs() + 1, 0), &mut init);
    match server.decapsulate(None, &init, &mut sbuf) {
        TunnResult::WriteToNetwork(r) => assert!(proto::response(&wrong, &p2, r).is_none()),
        _ => println!("  server ignores an initiation made for another key (as it should)"),
    }
}

fn main() {
    // Keys in WireGuard's base64 form.
    let k = key();
    let b64 = {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in k.chunks(3) {
            let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
            let v = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            for i in 0..4 {
                if i <= c.len() {
                    s.push(T[(v >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    };
    assert_eq!(proto::key_from_base64(&b64), Some(k), "base64 key");
    assert!(proto::key_from_base64("short").is_none());
    println!("base64 keys ok");
    for psk in [false, true] {
        run(psk);
    }
    println!("ALL OK");
}
