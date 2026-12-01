//! The Flex's audio on the dial's speaker, in Flex TRX mode.
//!
//! The radio sends our streams as VITA-49 packets over UDP to
//! [`flex::udp_port`] (`client udpport`). `remote_audio_rx` with
//! `compression=none` is packet class 0x03E3: a 28-byte header (stream id at
//! 4, class code at 14), then 128 stereo frames of big-endian f32 at 24 kHz
//! (checked against the 6600 from the Mac, 2026-11-25; AetherSDR's
//! `PanadapterStream` reads the same). We ask for `compression=opus`
//! instead (2026-12-01): class 0x8005, one Opus packet per VITA packet
//! (24 kHz stereo, 10 ms, ~66 bytes), 100 a second and ~10 kB/s against
//! 187.5 and ~197 kB/s, so far less Wi-Fi airtime. libopus (fixed point,
//! third_party/opus) decodes it to mono; a gap in the 4-bit packet count
//! gets Opus's own loss concealment. Our GUI client's panadapter frames
//! (0x8003, 360 points, 8 a second, ~6 kB/s) go to [`PAN`] for the TUNE
//! page; its waterfall (0x8004) is slowed to nothing by flex.rs.
//!
//! Transmit: while push-to-talk is held the mic's 16 kHz blocks
//! ([`crate::mic::TXQ`]) are resampled to 24 kHz and sent to the radio's UDP
//! port 4991 on our `dax_tx` stream, class 0x0123 ("reduced" DAX: 128 mono
//! big-endian i16 per packet), header as AetherSDR builds it
//! (`AudioEngine.cpp`: IF data with stream id, class id present, TSI 3,
//! TSF 1, a 4-bit packet count, 7 header words).

use core::sync::atomic::Ordering;

use embassy_futures::select::{Either, select};
use embassy_net::{
    IpAddress, IpEndpoint, Ipv4Address, Stack,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, Instant, with_timeout};

use super::flex;
use crate::audio;

/// Buffers in PSRAM (main.rs places them).
pub struct FlexMem {
    /// 48 KB / 48 packets: a phone hotspot delivers in bursts of ~30
    /// (16 KB / 16 lost ~15% of the audio through the VPN, 2026-11-27).
    pub rx: [u8; 49152],
    /// The socket's packet slots, written before use (all-zero is not a
    /// valid `PacketMetadata`).
    pub rm: [PacketMetadata; 48],
    pub tx: [u8; 2048],
    pub pkt: [u8; 1600],
    /// The Opus decoder's state (opus_decoder_init; ~18 KB for one channel).
    pub opus: [u8; 32768],
    pub opus_scratch: [u8; OPUS_SCRATCH],
    /// One decoded packet: up to 120 ms at 24 kHz, mono.
    pub pcm: [i16; 2880],
}

/// DEBUG: the dry transmit test below (off in normal use). On, the dial
/// sends synthetic transmit packets to the Mac (<mac-ip>:9999) from
/// 15 s after boot, never keying the radio, and logs how the sends go: the
/// tool for the open uplink problem (HANDOVER, Flex TRX).
const UPLINK_TEST: bool = false;
/// DEBUG: the dry transmit's blocks are made here, not by the mic.
const SYNTH: bool = true;
const MIC_TOO: bool = true;
/// DEBUG test D: wake the screen 10 times a second, as the mic did.
const WAKE_UI: bool = false;
static DRY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The AP's signal at the dial, dBm (main's Wi-Fi task writes it; 0 = not
/// known). In the transmit log line.
/// DEBUG: the dry test wants the receive stream off, as push-to-talk does
/// (flex.rs removes / re-creates it).
pub static RX_OFF: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// When it was last wanted back on (ms since boot), to time its return.
pub static RX_BACK_AT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// How much of the mic's audio left the dial in the last 2 s of a
/// transmission, percent (255 = not known), for the mic TX screen.
pub static SENT_PCT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(255);
pub static RSSI: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
const PCC_AUDIO: u16 = 0x03E3;
/// Opus audio (`compression=opus`).
const PCC_OPUS: u16 = 0x8005;

/// libopus's pseudostack (GLOBAL_STACK_SIZE in build.rs).
const OPUS_SCRATCH: usize = 24_000;
static SCRATCH: core::sync::atomic::AtomicPtr<u8> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

unsafe extern "C" {
    fn opus_decoder_get_size(channels: i32) -> i32;
    fn opus_decoder_init(st: *mut u8, fs: i32, channels: i32) -> i32;
    fn opus_decode(st: *mut u8, data: *const u8, len: i32, pcm: *mut i16, frame_size: i32, decode_fec: i32) -> i32;
}

/// libopus's scratch (opus_esp.h): the PSRAM area in [`FlexMem`], once.
#[unsafe(no_mangle)]
extern "C" fn opus_esp_scratch(size: usize) -> *mut u8 {
    if size > OPUS_SCRATCH {
        return core::ptr::null_mut();
    }
    SCRATCH.load(Ordering::Relaxed)
}
/// Our panadapter's frames (FFT as y pixels).
const PCC_PAN: u16 = 0x8003;

/// The latest panadapter frame, for the TUNE page of Flex TRX.
pub struct PanData {
    /// A y pixel per point (0 = top), as the radio sends them.
    pub bins: [u8; PAN_W],
    pub n: usize,
    /// Counts complete frames.
    pub seq: u32,
}
pub const PAN_W: usize = dial_view::flex_view::PAN_W;
pub static PAN: embassy_sync::blocking_mutex::Mutex<embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex, core::cell::RefCell<PanData>> =
    embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(PanData { bins: [0; PAN_W], n: 0, seq: 0 }));
/// When the last complete frame came (ms since boot; 0 = never).
pub static PAN_AT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The panadapter's centre and width, Hz, and our slice's filter edges
/// (flex.rs writes them from the radio's statuses).
pub static PAN_CENTER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub static PAN_SPAN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The span the ZOOM page asks for (Hz); flex.rs sends it with the centre.
pub static PAN_WANT_SPAN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(48_000);
/// Wakes the Flex session so a new span goes out at once (it otherwise
/// waits for the radio's next line or its 2 s tick).
pub static PAN_WAKE: embassy_sync::signal::Signal<embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex, ()> = embassy_sync::signal::Signal::new();
/// The panadapter's level range, dBm (y pixel 0 = max).
pub static PAN_MIN: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
pub static PAN_MAX: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
pub static FILTER_LO: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
pub static FILTER_HI: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// A panadapter packet: start bin, bins here, bin size, bins in the frame
/// (u16 each), frame number (u32), then the bins (u16, big-endian).
fn pan_packet(p: &[u8]) {
    if p.len() < 12 {
        return;
    }
    let w = |i: usize| u16::from_be_bytes([p[i], p[i + 1]]) as usize;
    let (start, num, size, total) = (w(0), w(2), w(4), w(6));
    if size != 2 || p.len() < 12 + num * 2 {
        return;
    }
    let done = PAN.lock(|d| {
        let mut d = d.borrow_mut();
        for i in 0..num {
            if start + i < PAN_W {
                d.bins[start + i] = w(12 + i * 2).min(255) as u8;
            }
        }
        let done = start + num >= total;
        if done {
            d.n = total.min(PAN_W);
            d.seq = d.seq.wrapping_add(1);
        }
        done
    });
    if done {
        PAN_AT.store((Instant::now().as_millis() as u32).max(1), Ordering::Relaxed);
        super::CHANGED.signal(());
    }
}
const PCC_DAX_TX: u32 = 0x0123;
/// The radio's VITA-49 port on the LAN.
const RADIO_UDP: u16 = 4991;

/// Where the radio takes our packets: its LAN port, or over SmartLink its
/// public UDP port.
fn radio_udp() -> u16 {
    match flex::RADIO_UDP.load(Ordering::Relaxed) {
        0 => RADIO_UDP,
        p => p,
    }
}
/// Mono samples per transmit packet.
const TX_SAMPLES: usize = 128;
const RATE: u32 = 24_000;
/// Speaker volume, percent: the slice's own audio level does the rest.
const VOLUME: u32 = 85;

/// DEBUG: the dry transmit test is running.
pub fn dry() -> bool {
    UPLINK_TEST && DRY.load(Ordering::Relaxed)
}

pub async fn run(stack: Stack<'static>, mem: &'static mut FlexMem) -> ! {
    let FlexMem { rx, rm, tx, pkt, opus, opus_scratch, pcm } = mem;
    SCRATCH.store(opus_scratch.as_mut_ptr(), Ordering::Relaxed);
    // SAFETY: plain C call.
    let need = unsafe { opus_decoder_get_size(1) } as usize;
    log::info!("flex audio: Opus decoder {need} B");
    assert!(need <= opus.len(), "Opus decoder state too big");
    // The next packet count expected (None: the next packet starts over).
    let mut next_count: Option<u8> = None;
    let mut opus_ready = false;
    let (mut lost, mut fails, mut decode_us) = (0u32, 0u32, 0u32);
    // The socket lives on the network the Flex link uses: Wi-Fi, or the
    // WireGuard tunnel's stack (`crate::wg`).
    loop {
    let via = flex::VIA_TUN.load(Ordering::Relaxed);
    let net = if via { crate::wg::stack().unwrap_or(stack) } else { stack };
    for m in rm.iter_mut() {
        // SAFETY: writing a valid value over memory nothing reads yet.
        unsafe { core::ptr::write(m, PacketMetadata::EMPTY) };
    }
    let mut tm = [PacketMetadata::EMPTY; 4];
    let mut sock = UdpSocket::new(net, &mut rm[..], &mut rx[..], &mut tm, &mut tx[..]);
    if let Err(e) = sock.bind(flex::udp_port()) {
        log::warn!("flex audio: bind: {e:?}");
    }
    let mut playing = false;
    let mut last = Instant::now();
    let (mut pkts, mut other, mut stat_at) = (0u32, 0u32, Instant::now());
    let mut rssi_low = 0i32;
    // Transmit: the 16 -> 24 kHz resampler's last input sample, the packet
    // being filled, and the 4-bit packet count.
    let mut prev = 0i32;
    let mut out = [0u8; 28 + TX_SAMPLES * 2];
    let (mut fill, mut count, mut sent) = (0usize, 0u32, 0u32);
    // Packets sent since the 10 s line (its own count: sharing `sent` zeroed
    // the 2 s window and showed "AUDIO SENT 10%" once every 10 s).
    let mut sent10 = 0u32;
    let (mut blocks, mut fails, mut slow, mut tx_at) = (0u32, 0u32, 0u32, Instant::now());
    // Sends that had to wait (over 5 ms): how many, and their total time.
    let (mut waits, mut wait_us) = (0u32, 0u32);
    let burst_at = Instant::now();
    let mut synth_at = Instant::now();
    let ab = 0u32;
    // SmartLink: `client udp_register` packets to the radio's public UDP
    // port open the way back through both NATs (the radio sends our streams
    // to where they came from). Every 200 ms until the radio's packets
    // arrive, then every 5 s to keep the NAT mappings (rx-hub's timing).
    let (mut reg_at, mut reg_handle, mut heard) = (Instant::now(), 0u32, false);
    loop {
        if flex::VIA_WAN.load(Ordering::Relaxed) {
            let (h, ip) = (flex::HANDLE.load(Ordering::Relaxed), flex::RADIO_IP.load(Ordering::Relaxed));
            if h != reg_handle {
                (reg_handle, heard) = (h, false);
            }
            let every = Duration::from_millis(if heard { 5000 } else { 200 });
            if h != 0 && ip != 0 && reg_at.elapsed() >= every {
                let mut m: heapless::String<48> = heapless::String::new();
                let _ = core::fmt::Write::write_fmt(&mut m, format_args!("client udp_register handle=0x{h:08X}"));
                let to = IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::from(ip.to_be_bytes())), radio_udp());
                if let Err(e) = sock.send_to(m.as_bytes(), to).await {
                    log::warn!("flex audio: udp_register: {e:?}");
                }
                reg_at = Instant::now();
            }
        }
        // The link moved between direct and the tunnel: a new socket on
        // the other network stack.
        if flex::VIA_TUN.load(Ordering::Relaxed) != via {
            log::info!("flex audio: moving to the {}", if via { "direct link" } else { "VPN tunnel" });
            break;
        }
        // The mic's blocks first: the radio's packets never stop (187 a
        // second, silence too while we transmit), and served first they
        // starved the transmit side (69 packets in 10 s, 2026-11-25).
        // DEBUG (dry transmit, 2026-11-25): from 15 s after boot, the real
        // transmit path with synthetic blocks to the Mac, the radio not
        // keyed; MIC_TOO also runs the mic beside it.
        if UPLINK_TEST && !DRY.load(Ordering::Relaxed) && burst_at.elapsed() >= Duration::from_secs(15) {
            DRY.store(true, Ordering::Relaxed);
            let _ = MIC_TOO;
            log::info!("dry transmit on (synthetic {SYNTH}, mic {MIC_TOO})");
        }
        // DEBUG: fake blocks at the mic's pace (10 ms).
        let source = async {
            if UPLINK_TEST && SYNTH && DRY.load(Ordering::Relaxed) {
                // The deadline moves only when it is reached: this future is
                // dropped whenever a packet from the radio wins the select
                // (187 a second), and moving it before the wait pushed it
                // out of reach (no blocks at all once the radio streamed).
                let due = synth_at.max(Instant::now() - Duration::from_millis(40)) + Duration::from_millis(10);
                embassy_time::Timer::at(due).await;
                synth_at = due;
                if WAKE_UI && (synth_at.as_millis() / 10) % 10 == 0 {
                    super::CHANGED.signal(());
                }
                [1000i16; crate::mic::BLOCK]
            } else {
                crate::mic::TXQ.receive().await
            }
        };
        let got = match select(
            source,
            with_timeout(Duration::from_millis(200), sock.recv_from(&mut pkt[..])),
        )
        .await
        {
            Either::Second(g) => g,
            Either::First(block) => {
                let (tx_id, ip) = (flex::TX_STREAM.load(Ordering::Relaxed), flex::RADIO_IP.load(Ordering::Relaxed));
                let dry = UPLINK_TEST && DRY.load(Ordering::Relaxed);
                if !dry && (!flex::KEYED.load(Ordering::Relaxed) || tx_id == 0 || ip == 0) {
                    fill = 0;
                    // The next transmission's counts start clean.
                    (blocks, sent, fails, slow, tx_at) = (0, 0, 0, 0, Instant::now());
                    (waits, wait_us) = (0, 0);
                    SENT_PCT.store(255, Ordering::Relaxed);
                    continue;
                }
                // A new transmission: the counts and the 2 s window start now
                // (no block comes between transmissions to reset them).
                if tx_at.elapsed() > Duration::from_millis(2500) {
                    (blocks, sent, fails, slow, tx_at) = (0, 0, 0, 0, Instant::now());
                    (waits, wait_us) = (0, 0);
                    SENT_PCT.store(255, Ordering::Relaxed);
                }
                let to = if dry {
                    IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::new(0, 0, 0, 0)), 9999)
                } else {
                    IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::from(ip.to_be_bytes())), radio_udp())
                };
                // 2 in -> 3 out, linear: outputs at input positions
                // k * 2/3, between the previous sample and this one.
                for pair in block.chunks_exact(2) {
                    let (a, b) = (pair[0] as i32, pair[1] as i32);
                    let o = [prev, (prev + 2 * a) / 3, (2 * a + b) / 3];
                    prev = b;
                    for v in o {
                        out[28 + fill * 2..30 + fill * 2].copy_from_slice(&(v as i16).to_be_bytes());
                        fill += 1;
                        if fill == TX_SAMPLES {
                            fill = 0;
                            let words = (out.len() / 4) as u32;
                            let hdr = (1 << 28) | (1 << 27) | (3 << 22) | (1 << 20) | ((count & 0xF) << 16) | words;
                            count = count.wrapping_add(1);
                            out[0..4].copy_from_slice(&hdr.to_be_bytes());
                            out[4..8].copy_from_slice(&tx_id.to_be_bytes());
                            out[8..12].copy_from_slice(&0x001C_2Du32.to_be_bytes());
                            out[12..16].copy_from_slice(&((0x534C << 16) | PCC_DAX_TX).to_be_bytes());
                            out[16..28].fill(0);
                            let t0 = Instant::now();
                            match sock.send_to(&out, to).await {
                                Ok(()) => {
                                    sent += 1;
                                    sent10 += 1;
                                }
                                Err(e) => {
                                    fails += 1;
                                    if fails == 1 {
                                        log::warn!("flex audio: send: {e:?}");
                                    }
                                }
                            }
                            let us = t0.elapsed().as_micros() as u32;
                            slow = slow.max(us);
                            if us > 5000 {
                                waits += 1;
                                wait_us += us;
                            }
                        }
                    }
                }
                blocks += 1;
                if tx_at.elapsed() >= Duration::from_secs(2) {
                    let mic = crate::mic::TX.load(Ordering::Relaxed);
                    log::info!(
                        "flex audio: tx {blocks} blocks, {sent} sent, slowest send {slow} us, {waits} waits {} ms in 2 s; mic {mic}, in {} pkts, rssi {}",
                        wait_us / 1000,
                        pkts + other,
                        RSSI.load(Ordering::Relaxed)
                    );
                    // 187.5 packets a second is all of it.
                    let due = (tx_at.elapsed().as_millis() as u32 * 3 / 16).max(1);
                    SENT_PCT.store((sent * 100 / due).min(100) as u8, Ordering::Relaxed);
                    (blocks, sent, fails, slow, tx_at) = (0, 0, 0, 0, Instant::now());
                    (waits, wait_us) = (0, 0);
                    (pkts, other) = (0, 0);
                    if dry {
                        // As in a real transmission: no receive stream.
                        let _ = ab;
                        RX_OFF.store(true, Ordering::Relaxed);
                    }
                }
                continue;
            }
        };
        let id = flex::RX_STREAM.load(Ordering::Relaxed);
        // Only while the dial shows the Flex, and the mic test isn't using
        // the speaker.
        let want = flex::TRX.load(Ordering::Relaxed)
            && id != 0
            && !super::uber_active()
            && !crate::mic::TESTING.load(Ordering::Relaxed);
        if let Ok(Ok((n, _))) = got
            && n >= 28
        {
            if !heard && flex::VIA_WAN.load(Ordering::Relaxed) {
                log::info!("flex audio: the radio's packets arrive over SmartLink");
            }
            heard = true;
            let p = &pkt[..n];
            let sid = u32::from_be_bytes([p[4], p[5], p[6], p[7]]);
            let pcc = u16::from_be_bytes([p[14], p[15]]);
            if want && (pcc == PCC_AUDIO || pcc == PCC_OPUS) && sid == id {
                if !playing {
                    let back = RX_BACK_AT.swap(0, Ordering::Relaxed);
                    if back != 0 {
                        log::info!("flex audio: back {} ms after asking", (Instant::now().as_millis() as u32).wrapping_sub(back));
                    }
                    log::info!("flex audio: playing");
                    audio::ext_start(RATE, VOLUME);
                    playing = true;
                    next_count = None;
                    // A fresh decoder per stream: no history from the last.
                    // SAFETY: `opus` is ours, big enough (checked above).
                    opus_ready = unsafe { opus_decoder_init(opus.as_mut_ptr(), RATE as i32, 1) } == 0;
                }
                last = Instant::now();
                pkts += 1;
                if pcc == PCC_OPUS {
                    // The decoder failed to start: nothing to play.
                    if opus_ready {
                        let count = p[1] & 0x0f;
                        // Trailer present (T bit): its 4 bytes are not Opus.
                        let end = if p[0] & 0x04 != 0 { n.saturating_sub(4) } else { n };
                        let t0 = Instant::now();
                        // Lost packets (up to 3 in a row): Opus conceals them
                        // from its history, 10 ms each.
                        if let Some(want_n) = next_count {
                            let gap = count.wrapping_sub(want_n) & 0x0f;
                            if gap > 0 && gap <= 3 {
                                for _ in 0..gap {
                                    // SAFETY: decoder initialised; pcm holds 2880.
                                    let k = unsafe { opus_decode(opus.as_mut_ptr(), core::ptr::null(), 0, pcm.as_mut_ptr(), 240, 0) };
                                    lost += 1;
                                    for &v in pcm.iter().take(k.max(0) as usize) {
                                        audio::ext_push(v);
                                    }
                                }
                            } else if gap > 3 {
                                lost += gap as u32;
                            }
                        }
                        next_count = Some((count + 1) & 0x0f);
                        let data = &p[28..end.max(28)];
                        // SAFETY: as above; data is a live slice.
                        let k = unsafe { opus_decode(opus.as_mut_ptr(), data.as_ptr(), data.len() as i32, pcm.as_mut_ptr(), pcm.len() as i32, 0) };
                        if k < 0 {
                            fails += 1;
                        }
                        for &v in pcm.iter().take(k.max(0) as usize) {
                            audio::ext_push(v);
                        }
                        decode_us = decode_us.max(t0.elapsed().as_micros() as u32);
                        // A decode takes up to ~7 ms, and a burst of queued
                        // packets returns from recv_from without waiting:
                        // let Wi-Fi, the network and HA run between them
                        // (core 0 stalled up to 45 ms without this).
                        embassy_futures::yield_now().await;
                    }
                } else {
                    for f in p[28..].chunks_exact(8) {
                        let l = f32::from_be_bytes([f[0], f[1], f[2], f[3]]);
                        let r = f32::from_be_bytes([f[4], f[5], f[6], f[7]]);
                        audio::ext_push(((l + r) * 16383.5).clamp(-32768.0, 32767.0) as i16);
                    }
                }
            } else if pcc == PCC_PAN && flex::TRX.load(Ordering::Relaxed) && !super::uber_active() {
                pan_packet(&p[28..]);
                other += 1;
            } else {
                other += 1;
            }
        }
        if playing && (!want || last.elapsed() > Duration::from_secs(1)) {
            log::info!("flex audio: stopped");
            audio::ext_end();
            playing = false;
        }
        // The Wi-Fi signal beside the counts: do drops follow it? (0 = not
        // joined.)
        let rssi = RSSI.load(Ordering::Relaxed);
        if rssi != 0 && (rssi_low == 0 || rssi < rssi_low) {
            rssi_low = rssi;
        }
        if stat_at.elapsed() >= Duration::from_secs(10) {
            if pkts + other + sent10 > 0 {
                log::info!("flex audio: {pkts} audio packets, {other} others, {sent10} sent in 10 s; Wi-Fi {rssi} dBm (lowest {rssi_low}); Opus {lost} lost, {fails} bad, slowest decode {decode_us} us");
                (lost, fails, decode_us) = (0, 0, 0);
            }
            (pkts, other, sent10, stat_at) = (0, 0, 0, Instant::now());
            rssi_low = 0;
        }
    }
    }
}
