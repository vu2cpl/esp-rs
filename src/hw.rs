//! Knob, touch (CST816), haptic motor (DRV2605) and LED ring (WS2812).
//!
//! Inputs become [`Event`]s on [`EVENTS`]; the UI is the only consumer.

use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::{
    Async,
    gpio::{Input, Output},
    i2c::master::I2c,
};
use smart_leds::RGB8;

#[derive(Clone, Copy, Debug)]
pub enum Event {
    /// One detent: +1 clockwise, -1 anticlockwise.
    Knob { dir: i8, at: Instant },
    Tap { x: u16, y: u16 },
    LongPress { x: u16, y: u16 },
    /// Finger held 5 s: go to setup mode.
    Hold5s,
}

pub static EVENTS: Channel<CriticalSectionRawMutex, Event, 32> = Channel::new();

// ------------------------------------------------------------------ knob

/// The knob is not quadrature: each detent pulls one line low for 50-80 ms,
/// GPIO1 for clockwise, GPIO2 for anticlockwise (docs/hardware.md).
pub async fn knob_task(mut cw: Input<'static>, mut ccw: Input<'static>) -> ! {
    loop {
        let dir = match select(cw.wait_for_falling_edge(), ccw.wait_for_falling_edge()).await {
            Either::First(()) => 1i8,
            Either::Second(()) => -1i8,
        };
        let at = Instant::now();
        // Debounce: a real detent is still low a few ms later. If this task
        // ran late (the screen was busy), trust the edge rather than drop a
        // detent whose pulse has already ended.
        Timer::after(Duration::from_millis(3)).await;
        let pin = if dir > 0 { &mut cw } else { &mut ccw };
        if pin.is_high() && at.elapsed() < Duration::from_millis(10) {
            continue;
        }
        let _ = EVENTS.try_send(Event::Knob { dir, at });
        // Wait out the pulse so its bounce isn't counted again.
        let _ = with_timeout(Duration::from_millis(150), pin.wait_for_high()).await;
        Timer::after(Duration::from_millis(2)).await;
    }
}

// ------------------------------------------------------------------ haptic

#[derive(Clone, Copy)]
pub enum Buzz {
    /// Light tick for a knob detent.
    Tick,
    /// Firmer click for a touch.
    Click,
}

pub static HAPTIC: Signal<CriticalSectionRawMutex, Buzz> = Signal::new();

const DRV2605: u8 = 0x5A;
const CST816: u8 = 0x15;

async fn wr(i2c: &mut I2c<'static, Async>, addr: u8, reg: u8, val: u8) -> bool {
    i2c.write_async(addr, &[reg, val]).await.is_ok()
}

/// DRV2605 as on madpsy/ubersdr_dial for the JC3636K718: ERM, ROM library 1,
/// internal trigger, single-effect sequences.
async fn haptic_init(i2c: &mut I2c<'static, Async>) -> bool {
    let mut st = [0u8; 1];
    if i2c.write_read_async(DRV2605, &[0x00], &mut st).await.is_err() {
        log::warn!("haptic: DRV2605 not found at 0x5A");
        return false;
    }
    log::info!("haptic: DRV2605 id {}", (st[0] >> 5) & 7);
    wr(i2c, DRV2605, 0x01, 0x00).await // out of standby, internal trigger
        && wr(i2c, DRV2605, 0x03, 0x01).await // ERM library A
        && wr(i2c, DRV2605, 0x05, 0x00).await // end of sequence after slot 0
}

// ------------------------------------------------------------------ touch

async fn touch_read(i2c: &mut I2c<'static, Async>) -> Option<(u8, u16, u16)> {
    let mut d = [0u8; 6];
    i2c.write_read_async(CST816, &[0x01], &mut d).await.ok()?;
    let fingers = d[1];
    let x = (((d[2] & 0x0F) as u16) << 8) | d[3] as u16;
    let y = (((d[4] & 0x0F) as u16) << 8) | d[5] as u16;
    Some((fingers, x, y))
}

/// Reset the touch chip. Call before [`touch_held`] or [`i2c_task`].
pub async fn touch_reset(rst: &mut Output<'static>) {
    rst.set_low();
    Timer::after(Duration::from_millis(10)).await;
    rst.set_high();
    Timer::after(Duration::from_millis(60)).await;
}

/// True when a finger stays on the screen for the whole window (setup-mode
/// gesture: hold the screen while switching on).
pub async fn touch_held(i2c: &mut I2c<'static, Async>, window: Duration) -> bool {
    let end = Instant::now() + window;
    let mut seen = 0;
    while Instant::now() < end {
        match touch_read(i2c).await {
            Some((f, _, _)) if f > 0 => seen += 1,
            _ => return false,
        }
        Timer::after(Duration::from_millis(100)).await;
    }
    seen > 0
}

/// Owns the I2C bus shared by touch and haptic.
///
/// A touch starts on an INT edge. While a finger is down the chip is asked
/// every 100 ms whether it is still there: INT pulses can't be trusted to
/// repeat during a steady hold (relying on them made every hold look like a
/// tap on the board, so the 5 s setup hold never fired).
pub async fn i2c_task(mut i2c: I2c<'static, Async>, mut int: Input<'static>, haptic_on: bool) -> ! {
    let haptic = haptic_on && haptic_init(&mut i2c).await;
    let mut last_buzz = Instant::from_ticks(0);
    // (start, x, y, long-press already sent)
    let mut down: Option<(Instant, u16, u16, bool)> = None;
    let mut hold_sent = false;

    loop {
        let timeout = if down.is_some() { Duration::from_millis(100) } else { Duration::from_secs(3600) };
        let ev = select(with_timeout(timeout, int.wait_for_falling_edge()), HAPTIC.wait()).await;
        match ev {
            // An edge, or a poll tick while a finger is down: read the chip.
            Either::First(r) => {
                if r.is_err() && down.is_none() {
                    continue;
                }
                match touch_read(&mut i2c).await {
                    Some((f, x, y)) if f > 0 => match &mut down {
                        None => down = Some((Instant::now(), x, y, false)),
                        Some((t, x0, y0, sent)) => {
                            if !*sent && t.elapsed() > Duration::from_millis(800) {
                                *sent = true;
                                let _ = EVENTS.try_send(Event::LongPress { x: *x0, y: *y0 });
                            }
                            if !hold_sent && t.elapsed() > Duration::from_secs(5) {
                                hold_sent = true;
                                let _ = EVENTS.try_send(Event::Hold5s);
                            }
                        }
                    },
                    // No finger (or the chip didn't answer): released.
                    _ => {
                        hold_sent = false;
                        release(&mut down);
                    }
                }
            }
            Either::Second(b) => {
                if !haptic {
                    continue;
                }
                let (fx, gap) = match b {
                    Buzz::Tick => (26u8, 35u64), // "Sharp Tick 3 - 60%"
                    Buzz::Click => (6u8, 60u64), // "Sharp Click - 60%"
                };
                // Fast spins: don't smear the ticks into a buzz.
                if last_buzz.elapsed() < Duration::from_millis(gap) {
                    continue;
                }
                last_buzz = Instant::now();
                let _ = wr(&mut i2c, DRV2605, 0x04, fx).await && wr(&mut i2c, DRV2605, 0x0C, 1).await;
            }
        }
    }
}

fn release(down: &mut Option<(Instant, u16, u16, bool)>) {
    if let Some((_, x, y, long)) = down.take()
        && !long
    {
        let _ = EVENTS.try_send(Event::Tap { x, y });
    }
}

// ------------------------------------------------------------------ LED ring

pub const RING_LEDS: usize = 13;
pub static RING: Signal<CriticalSectionRawMutex, [RGB8; RING_LEDS]> = Signal::new();
