//! Knob, touch (CST816), haptic motor (DRV2605) and LED ring (WS2812).
//!
//! Inputs become [`Event`]s on [`EVENTS`]; the UI is the only consumer.

use core::sync::atomic::{AtomicBool, Ordering};

use embassy_futures::select::{Either, Either3, select, select3};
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
    /// A finger moved up (dy < 0) or down this far and let go.
    Swipe { dy: i16 },
    /// Finger held 5 s: go to setup mode.
    Hold5s,
    /// A finger has rested in one place for [`HOLD`] (push-to-talk starts
    /// here); always followed by `HoldEnd` when it lifts.
    HoldStart { x: u16, y: u16 },
    HoldEnd,
}

/// A steady finger this long is a hold (push-to-talk).
const HOLD: Duration = Duration::from_millis(350);
/// The UI took the hold as push-to-talk: the 5 s setup hold must not fire.
pub static PTT_HELD: AtomicBool = AtomicBool::new(false);

pub static EVENTS: Channel<CriticalSectionRawMutex, Event, 32> = Channel::new();

// ------------------------------------------------------------------ knob

/// The knob is not quadrature: each detent pulls one line low for 50-80 ms,
/// GPIO1 for clockwise, GPIO2 for anticlockwise (docs/hardware.md).
pub async fn knob_task(mut cw: Input<'static>, mut ccw: Input<'static>, lpwr: esp_hal::peripherals::LPWR<'static>) -> ! {
    let mut lpwr = Some(lpwr);
    loop {
        let dir = match select3(cw.wait_for_falling_edge(), ccw.wait_for_falling_edge(), SLEEP.wait()).await {
            Either3::First(()) => 1i8,
            Either3::Second(()) => -1i8,
            Either3::Third(()) => {
                if let Some(l) = lpwr.take() {
                    deep_sleep(&mut cw, &mut ccw, l);
                }
                continue;
            }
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

/// The UI asks for deep sleep (menu: Sleep after); the knob wakes the dial,
/// which then starts afresh (the start-up chooser is skipped).
pub static SLEEP: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Deep sleep until a knob line goes low. Both lines idle high (pulled up on
/// the board) and are RTC pads, so ext1 can watch them.
fn deep_sleep(cw: &mut Input<'static>, ccw: &mut Input<'static>, lpwr: esp_hal::peripherals::LPWR<'static>) {
    use esp_hal::{
        gpio::{Event as GpioEvent, WakeupConfig},
        rtc_cntl::sleep::{LowPower, RtcSleepConfig},
    };
    let wc = WakeupConfig::default().with_low_power_path(true);
    for p in [cw, ccw] {
        p.listen(GpioEvent::LowLevel);
        if let Err(e) = p.apply_wakeup_config(&wc) {
            log::warn!("sleep: knob wake: {e:?}");
            return;
        }
    }
    log::info!("sleep: deep sleep until the knob turns");
    let mut lp = LowPower::new(lpwr);
    lp.sleep_deep_with_rejection(RtcSleepConfig::deep());
    // Rejected: a knob line was already low. Start afresh instead.
    esp_hal::system::software_reset();
}

/// Woke from deep sleep (so skip the start-up chooser).
pub fn woke_from_sleep() -> bool {
    esp_hal::rtc_cntl::reset_reason(esp_hal::system::Cpu::ProCpu) == Some(esp_hal::rtc_cntl::SocResetReason::CoreDeepSleep)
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
/// Buzzes wanted (menu: Haptics); the motor is set up either way.
pub static HAPTIC_ON: AtomicBool = AtomicBool::new(true);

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
    HAPTIC_ON.store(haptic_on, Ordering::Relaxed);
    let haptic = haptic_init(&mut i2c).await;
    let mut last_buzz = Instant::from_ticks(0);
    // (start, x, y, long-press already sent)
    let mut down: Option<(Instant, u16, u16, bool)> = None;
    let mut hold_sent = false;
    // HoldStart sent for this touch (HoldEnd is owed).
    let mut holding = false;
    let mut last_y = 0u16;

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
                        None => {
                            down = Some((Instant::now(), x, y, false));
                            last_y = y;
                        }
                        Some((t, x0, y0, sent)) => {
                            last_y = y;
                            // A moving finger is a swipe, never a long press.
                            if (y as i32 - *y0 as i32).abs() > SWIPE {
                                *sent = true;
                            }
                            if !holding && !*sent && t.elapsed() > HOLD {
                                holding = true;
                                let _ = EVENTS.try_send(Event::HoldStart { x: *x0, y: *y0 });
                            }
                            if !*sent && t.elapsed() > Duration::from_millis(800) {
                                *sent = true;
                                let _ = EVENTS.try_send(Event::LongPress { x: *x0, y: *y0 });
                            }
                            if !hold_sent && !PTT_HELD.load(Ordering::Relaxed) && t.elapsed() > Duration::from_secs(5) {
                                hold_sent = true;
                                let _ = EVENTS.try_send(Event::Hold5s);
                            }
                        }
                    },
                    // No finger (or the chip didn't answer): released.
                    _ => {
                        hold_sent = false;
                        if holding {
                            holding = false;
                            // Must arrive: it ends a transmission.
                            EVENTS.send(Event::HoldEnd).await;
                        }
                        release(&mut down, last_y);
                    }
                }
            }
            Either::Second(b) => {
                if !haptic || !HAPTIC_ON.load(Ordering::Relaxed) {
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

/// Moved further than this (px): a swipe, not a tap.
const SWIPE: i32 = 25;

fn release(down: &mut Option<(Instant, u16, u16, bool)>, last_y: u16) {
    if let Some((_, x, y, long)) = down.take() {
        let dy = last_y as i32 - y as i32;
        if dy.abs() > SWIPE {
            let _ = EVENTS.try_send(Event::Swipe { dy: dy as i16 });
        } else if !long {
            let _ = EVENTS.try_send(Event::Tap { x, y });
        }
    }
}

// ------------------------------------------------------------------ LED ring

pub const RING_LEDS: usize = 13;
pub static RING: Signal<CriticalSectionRawMutex, [RGB8; RING_LEDS]> = Signal::new();
