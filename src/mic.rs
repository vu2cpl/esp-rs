//! The board's PDM microphone (CLK GPIO5, DATA GPIO4), for now only a test:
//! the menu's "Mic test" shows its level and records 3 s, then plays them
//! back on the speaker. The first step towards a Flex client with TX.
//!
//! - I2S0 in PDM RX mode: only I2S0 has the hardware PDM-to-PCM filter on
//!   the ESP32-S3, so the speaker's DAC is on I2S1 ([`crate::audio::play`]).
//! - 16 kHz mono 16-bit on the right slot, as the ESPHome voice-assistant
//!   config for this board (MichalZaniewicz/esphome-guition-jc3636k718c-va).
//! - The samples sit on a large constant offset (~-27 dBFS) that the
//!   hardware high-pass doesn't remove, so a software high-pass (~30 Hz)
//!   takes it off, then [`GAIN`] lifts the voice.
//! - Runs only while the test screen is open ([`TESTING`]); otherwise the
//!   I2S unit is stopped.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::{
    dma_rx_stream_buffer,
    i2s::{master::{I2s, PdmConfig, PdmRxConfig, PdmSlotMode}, pdm::PdmSlotMask},
    peripherals::{DMA_CH2, GPIO4, GPIO5, I2S0},
    time::Rate,
};

use crate::audio;

pub const RATE: u32 = 16_000;
/// The recording: 3 s at [`RATE`].
pub const CLIP: usize = 3 * RATE as usize;

/// Software gain after the offset is removed (the voice peaks only ~-20 dBFS).
const GAIN: i32 = 4;

/// The recording, in PSRAM (main.rs places it).
pub struct MicMem {
    pub clip: [i16; CLIP],
}

/// The test screen is open: run the mic (and keep UberSDR's audio off).
pub static TESTING: AtomicBool = AtomicBool::new(false);
/// Record, then play back.
pub static RECORD: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// 0 failed, 1 listening, 2 recording, 3 playing.
pub static STATE: AtomicU8 = AtomicU8::new(1);
/// Levels in dBFS x 10: RMS, peak.
pub static RMS: AtomicI32 = AtomicI32::new(-990);
pub static PEAK: AtomicI32 = AtomicI32::new(-990);
/// Samples recorded so far.
pub static RECORDED: AtomicI32 = AtomicI32::new(0);

fn db(ms: f32) -> i32 {
    if ms <= 0.0 { -990 } else { (10.0 * libm::log10f(ms / (32768.0 * 32768.0)) * 10.0) as i32 }
}

pub async fn run(i2s0: I2S0<'static>, dma: DMA_CH2<'static>, clk: GPIO5<'static>, din: GPIO4<'static>, mem: &'static mut MicMem) -> ! {
    let mut rxc = PdmRxConfig::new_pcm_default(Rate::from_hz(RATE), PdmSlotMode::Mono);
    rxc.slot.slot_mask = PdmSlotMask::RIGHT;
    let cfg = PdmConfig::rx_only(rxc);
    let i2s = match I2s::new_pdm(i2s0, dma, cfg) {
        Ok(i) => i.into_async(),
        Err(e) => {
            log::warn!("mic: PDM: {e:?}");
            STATE.store(0, Ordering::Relaxed);
            loop {
                Timer::after(Duration::from_secs(3600)).await;
            }
        }
    };
    let mut rx = i2s.i2s_rx.with_clk(clk).with_din(din).build();
    let mut buf = dma_rx_stream_buffer!(4096, 512);
    let clip = &mut mem.clip;
    'outer: loop {
        while !TESTING.load(Ordering::Relaxed) {
            Timer::after(Duration::from_millis(100)).await;
        }
        log::info!("mic: on");
        RECORD.reset();
        STATE.store(1, Ordering::Relaxed);
        let mut tr = match rx.read(buf) {
            Ok(t) => {
                eof_per_block();
                t
            }
            Err((e, r, b)) => {
                log::warn!("mic: DMA start: {e:?}");
                STATE.store(0, Ordering::Relaxed);
                rx = r;
                buf = b;
                while TESTING.load(Ordering::Relaxed) {
                    Timer::after(Duration::from_millis(100)).await;
                }
                continue;
            }
        };
        // Sums over 100 ms (1600 samples): squares, peak.
        let (mut sl, mut pk, mut n) = (0f32, 0i32, 0u32);
        // The offset, Q8 (starts at the value seen, so no thump).
        let mut dc: i32 = 0;
        let mut rec: Option<usize> = None;
        let mut log_at = Instant::now();
        let mut chunk = [0u8; 512];
        let mut play_now = false;
        // The stream buffer is not a ring: once the DMA has filled every
        // descriptor before we hand them back, it stops for good. So poll
        // (5 ms, the buffer holds 64 ms) and restart it if it ever stalls.
        let (mut bytes, mut restarts, mut last_data) = (0u32, 0u32, Instant::now());
        while TESTING.load(Ordering::Relaxed) && !play_now {
            Timer::after(Duration::from_millis(5)).await;
            if RECORD.signaled() && rec.is_none() {
                RECORD.reset();
                rec = Some(0);
                RECORDED.store(0, Ordering::Relaxed);
                STATE.store(2, Ordering::Relaxed);
                log::info!("mic: recording");
            }
            while tr.available_bytes() >= 4 {
                let want = tr.available_bytes().min(512) / 4 * 4;
                let k = tr.pop(&mut chunk[..want]);
                if k == 0 {
                    break;
                }
                bytes += k as u32;
                last_data = Instant::now();
                for f in chunk[..k].chunks_exact(2) {
                    // One-pole high-pass: y = x - mean, the mean tracking at ~20 Hz.
                    let x = i16::from_le_bytes([f[0], f[1]]) as i32;
                    if dc == 0 {
                        dc = x << 8;
                    }
                    dc += ((x << 8) - dc) >> 7;
                    let v = ((x - (dc >> 8)) * GAIN).clamp(-32768, 32767) as i16;
                    sl += v as f32 * v as f32;
                    pk = pk.max((v as i32).abs());
                    n += 1;
                    if let Some(i) = rec.as_mut() {
                        if *i < CLIP {
                            clip[*i] = v;
                            *i += 1;
                        }
                    }
                    if n == RATE / 10 {
                        let d = db(sl / n as f32);
                        RMS.store(d, Ordering::Relaxed);
                        PEAK.store(db(pk as f32 * pk as f32), Ordering::Relaxed);
                        (sl, pk, n) = (0.0, 0, 0);
                        crate::radio::CHANGED.signal(());
                    }
                }
            }
            if let Some(i) = rec {
                RECORDED.store(i as i32, Ordering::Relaxed);
                play_now = i >= CLIP;
            }
            if last_data.elapsed() > Duration::from_millis(100) {
                restarts += 1;
                let (r, b) = tr.stop();
                tr = match r.read(b) {
                    Ok(t) => {
                        eof_per_block();
                        t
                    }
                    Err((e, r, b)) => {
                        log::warn!("mic: DMA restart: {e:?}");
                        STATE.store(0, Ordering::Relaxed);
                        rx = r;
                        buf = b;
                        while TESTING.load(Ordering::Relaxed) {
                            Timer::after(Duration::from_millis(100)).await;
                        }
                        continue 'outer;
                    }
                };
                last_data = Instant::now();
            }
            if log_at.elapsed() >= Duration::from_secs(2) {
                log::info!(
                    "mic: rms {} dB, peak {} dB, {} B/s, {restarts} restarts",
                    RMS.load(Ordering::Relaxed) / 10,
                    PEAK.load(Ordering::Relaxed) / 10,
                    bytes as u64 * 1000 / log_at.elapsed().as_millis().max(1)
                );
                log_at = Instant::now();
                bytes = 0;
            }
        }
        // Stopped while it plays back: a running DMA would overflow.
        let (r, b) = tr.stop();
        rx = r;
        buf = b;
        if play_now {
            STATE.store(3, Ordering::Relaxed);
            crate::radio::CHANGED.signal(());
            play(clip).await;
            continue;
        }
        audio::clip_end();
        log::info!("mic: off");
    }
}

/// An end-of-block mark per DMA block (512 B = 256 samples of 16 bits), as
/// ESP-IDF sets it; esp-hal's `read` sets the 12-bit maximum (~8 KB), and
/// the stream kept stopping about there.
fn eof_per_block() {
    esp_hal::peripherals::I2S0::regs().rxeof_num().write(|w| unsafe { w.rx_eof_num().bits(255) });
}

/// Play the recording on the speaker (the mic's DMA is stopped meanwhile).
async fn play(clip: &[i16]) {
    log::info!("mic: playing back");
    audio::clip_start(RATE);
    for &s in clip {
        while !audio::clip_push(s) {
            Timer::after(Duration::from_millis(10)).await;
            if !TESTING.load(Ordering::Relaxed) {
                audio::clip_end();
                return;
            }
        }
    }
    // Let it play out.
    while audio::clip_left() > 0 && TESTING.load(Ordering::Relaxed) {
        Timer::after(Duration::from_millis(20)).await;
    }
    Timer::after(Duration::from_millis(100)).await;
    audio::clip_end();
}
