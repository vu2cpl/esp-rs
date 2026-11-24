//! Li-ion battery level on GPIO6 (ADC1), through a 10k/10k divider.
//!
//! The board has no charge-status pin, so "charging" is inferred the way
//! madpsy/ubersdr_dial does: the voltage sits at the charger's float level
//! (>= 4.13 V, also what USB with no cell reads) or keeps climbing. Readings
//! are oversampled and smoothed; the charger's ripple is otherwise visible.

use core::cell::Cell;

use critical_section::Mutex;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::{
    analog::adc::{Adc, AdcCalCurve, AdcPin},
    peripherals::{ADC1, GPIO6},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Battery {
    pub mv: u16,
    /// 0..=100.
    pub percent: u8,
    pub charging: bool,
}

static NOW: Mutex<Cell<Option<Battery>>> = Mutex::new(Cell::new(None));

/// The latest reading, `None` until the first one.
pub fn get() -> Option<Battery> {
    critical_section::with(|cs| NOW.borrow(cs).get())
}

/// Resting volts -> percent for this board (ESPHome calibration, via madpsy):
/// ~4.10 V full, ~3.20 V empty.
const CURVE: [(u16, u8); 10] = [
    (3200, 0),
    (3450, 5),
    (3600, 15),
    (3680, 25),
    (3750, 40),
    (3820, 55),
    (3900, 70),
    (3980, 82),
    (4050, 93),
    (4100, 100),
];

fn percent(mv: u16) -> u8 {
    if mv <= CURVE[0].0 {
        return 0;
    }
    for w in CURVE.windows(2) {
        let ((v0, p0), (v1, p1)) = (w[0], w[1]);
        if mv <= v1 {
            return p0 + ((mv - v0) as u32 * (p1 - p0) as u32 / (v1 - v0) as u32) as u8;
        }
    }
    100
}

pub type Pin = AdcPin<GPIO6<'static>, ADC1<'static>, AdcCalCurve<ADC1<'static>>>;

pub async fn task(mut adc: Adc<'static, ADC1<'static>, esp_hal::Blocking>, mut pin: Pin) -> ! {
    let mut smooth: Option<f32> = None;
    let mut n = 0u32;
    let (mut trend_ref, mut trend_at) = (0f32, Instant::now());
    let mut charging = false;
    let mut falling = 0u8;
    let mut shown: Option<u8> = None;
    let mut last_log = Instant::now();
    loop {
        // 64 samples; drop the top and bottom quarters (Wi-Fi transmit bursts
        // pull the rail down in spikes) and average the middle.
        let mut buf = [0u16; 64];
        for v in buf.iter_mut() {
            *v = adc.read_blocking(&mut pin);
        }
        buf.sort_unstable();
        let mid: u32 = buf[16..48].iter().map(|&v| v as u32).sum();
        let v = mid as f32 / 32.0 * 2.0; // the divider halves the rail
        // Settle fast for the first few seconds, then a ~25 s time constant:
        // the old 2.5 s one let the shown percent wander and dip into amber.
        n += 1;
        let k = if n < 12 { 0.3 } else { 0.01 };
        let s = match smooth {
            None => {
                trend_ref = v;
                trend_at = Instant::now();
                v
            }
            Some(s) => s + (v - s) * k,
        };
        smooth = Some(s);
        // Charging: at the charger's float level, or rising over 30 s. Once
        // seen it sticks until the voltage has fallen for two windows in a row,
        // so the icon doesn't flick between charging and not.
        if trend_at.elapsed() > Duration::from_secs(30) {
            let d = s - trend_ref;
            if d > 5.0 {
                charging = true;
                falling = 0;
            } else if d < -3.0 {
                falling += 1;
                if falling >= 2 {
                    charging = false;
                }
            }
            trend_ref = s;
            trend_at = Instant::now();
        }
        let raw = percent(s as u16);
        // Show whole 5 % steps, and move only when the reading is 4 % away
        // from what's shown (hysteresis), so it doesn't flicker on a boundary.
        let pct = match shown {
            Some(p) if (raw as i16 - p as i16).abs() < 4 => p,
            _ => ((raw as u16 + 2) / 5 * 5).min(100) as u8,
        };
        shown = Some(pct);
        let b = Battery { mv: s as u16, percent: pct, charging: s >= 4130.0 || charging };
        let changed = critical_section::with(|cs| {
            let cell = NOW.borrow(cs);
            let old = cell.get();
            cell.set(Some(b));
            old.map(|o| (o.percent, o.charging)) != Some((b.percent, b.charging))
        });
        if changed {
            crate::radio::CHANGED.signal(());
        }
        if last_log.elapsed() > Duration::from_secs(60) {
            last_log = Instant::now();
            log::info!("battery: {} mV ({} mV now), {}%{}", b.mv, v as u16, b.percent, if b.charging { ", charging/USB" } else { "" });
        }
        Timer::after(Duration::from_millis(250)).await;
    }
}
