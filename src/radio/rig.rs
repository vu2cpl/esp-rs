//! The Flex settings the cog menu's Radio list shows and changes: the
//! slice's filter, antennas, AGC and noise DSP, and the transmitter's RF
//! and tune power. `flex.rs` fills this from the radio's status lines; the
//! menu changes a value here at once (so the knob feels direct) and sends
//! [`Set`] to the radio, whose status then confirms it.
//!
//! Each slice keeps its own values, so the menu follows the slice in use.
//! The antenna lists are the radio's (the same for every slice).

use core::cell::RefCell;
use core::sync::atomic::{AtomicU32, Ordering};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use heapless::String;

use super::kv;

/// The noise DSP the menu offers, as the radio names them.
pub const DSP: [&str; 4] = ["nr", "nb", "anf", "wnb"];
/// AGC modes, as the radio names them.
pub const AGC: [&str; 4] = ["off", "slow", "med", "fast"];
pub const AGC_NAMES: [&str; 4] = ["Off", "Slow", "Med", "Fast"];

const SLICES: usize = 8;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Dsp {
    pub on: bool,
    pub level: u8,
}

/// One slice's settings (`known`: a status line for it has come in).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SliceRig {
    pub known: bool,
    pub lo: i16,
    pub hi: i16,
    /// Index into [`Rig::ants`] / [`Rig::tx_ants`]; 255 = not known.
    pub rxant: u8,
    pub txant: u8,
    /// Index into [`AGC`]; 255 = not known.
    pub agc: u8,
    pub dsp: [Dsp; 4],
}

#[derive(Clone, Debug)]
pub struct Rig {
    pub slices: [SliceRig; SLICES],
    /// The slice the dial works on.
    pub active: Option<u8>,
    /// "ANT1,ANT2,RX_A,RX_B,XVTA,XVTB"
    pub ants: String<64>,
    pub tx_ants: String<48>,
    pub rfpower: Option<u8>,
    pub tunepower: Option<u8>,
    pub max_power: u8,
    /// The power the menu last set, and when: the next knob step starts
    /// from it for [`HOLD`] (a reply to an older step made the steps jump
    /// back). The screen always shows what the radio reports, so a power
    /// the amp's side drives back down shows as it is (Manoj 2026-12-02).
    rf_set: Option<(u8, embassy_time::Instant)>,
    tune_set: Option<(u8, embassy_time::Instant)>,
}

const HOLD: embassy_time::Duration = embassy_time::Duration::from_millis(1000);

fn recent(set: Option<(u8, embassy_time::Instant)>) -> Option<u8> {
    set.filter(|(_, t)| t.elapsed() < HOLD).map(|(w, _)| w)
}

impl Rig {
    pub const fn new() -> Self {
        Self {
            slices: [SliceRig { known: false, lo: 0, hi: 0, rxant: 255, txant: 255, agc: 255, dsp: [Dsp { on: false, level: 0 }; 4] }; SLICES],
            active: None,
            ants: String::new(),
            tx_ants: String::new(),
            rfpower: None,
            tunepower: None,
            max_power: 100,
            rf_set: None,
            tune_set: None,
        }
    }

    /// Where the next RF / tune power knob step starts.
    pub fn rf_base(&self) -> Option<u8> {
        recent(self.rf_set).or(self.rfpower)
    }

    pub fn tune_base(&self) -> Option<u8> {
        recent(self.tune_set).or(self.tunepower)
    }

    /// The slice in use's settings.
    pub fn now(&self) -> Option<SliceRig> {
        self.active.map(|i| self.slices[i as usize]).filter(|s| s.known)
    }
}

/// What the menu asks the radio to change (on the slice in use).
#[derive(Clone, Copy, Debug)]
pub enum Set {
    Filter(i16, i16),
    RxAnt(u8),
    TxAnt(u8),
    Agc(u8),
    DspOn(u8, bool),
    DspLevel(u8, u8),
    RfPower(u8),
    TunePower(u8),
}

/// In PSRAM (main.rs places it): in DRAM its ~300 B came off core 0's
/// stack. Until then, [`EMPTY`] (in flash) answers.
static RIG: Mutex<CriticalSectionRawMutex, RefCell<Option<&'static mut Rig>>> = Mutex::new(RefCell::new(None));
static EMPTY: Rig = Rig::new();

pub fn init(m: &'static mut Rig) {
    RIG.lock(|r| *r.borrow_mut() = Some(m));
}
/// Goes up on every change (the menu redraws when it moves).
static VERSION: AtomicU32 = AtomicU32::new(0);

pub fn with<R>(f: impl FnOnce(&Rig) -> R) -> R {
    RIG.lock(|r| f(r.borrow().as_deref().unwrap_or(&EMPTY)))
}

pub fn version() -> u32 {
    VERSION.load(Ordering::Relaxed)
}

/// Change the state; the menu hears of it only if something changed.
fn update(f: impl FnOnce(&mut Rig) -> bool) {
    if RIG.lock(|r| r.borrow_mut().as_deref_mut().is_some_and(f)) {
        VERSION.fetch_add(1, Ordering::Relaxed);
        super::CHANGED.signal(());
    }
}

/// A new session: nothing known.
pub fn reset() {
    update(|r| {
        *r = Rig::new();
        true
    });
}

/// The name at `i` of a comma list.
pub fn ant(list: &str, i: u8) -> Option<&str> {
    list.split(',').nth(i as usize).filter(|s| !s.is_empty())
}

fn ant_index(list: &str, name: &str) -> u8 {
    list.split(',').position(|a| a == name).map_or(255, |i| i as u8)
}

fn set_list<const N: usize>(dst: &mut String<N>, v: &str) -> bool {
    if dst.as_str() == v {
        return false;
    }
    dst.clear();
    let _ = dst.push_str(&v[..v.len().min(N)]);
    true
}

/// A slice status line's body (after "slice <idx> ").
pub fn on_slice(idx: usize, body: &str) {
    if idx >= SLICES {
        return;
    }
    update(|r| {
        let mut ch = false;
        if let Some(v) = kv(body, "ant_list") {
            ch |= set_list(&mut r.ants, v);
        }
        if let Some(v) = kv(body, "tx_ant_list") {
            ch |= set_list(&mut r.tx_ants, v);
        }
        let (ants, tx_ants) = (r.ants.clone(), r.tx_ants.clone());
        let s = &mut r.slices[idx];
        let was = *s;
        s.known = true;
        if let Some(v) = kv(body, "filter_lo").and_then(|v| v.parse().ok()) {
            s.lo = v;
        }
        if let Some(v) = kv(body, "filter_hi").and_then(|v| v.parse().ok()) {
            s.hi = v;
        }
        if let Some(v) = kv(body, "rxant") {
            s.rxant = ant_index(&ants, v);
        }
        if let Some(v) = kv(body, "txant") {
            s.txant = ant_index(&tx_ants, v);
        }
        if let Some(v) = kv(body, "agc_mode") {
            s.agc = AGC.iter().position(|a| *a == v).map_or(255, |i| i as u8);
        }
        for (k, name) in DSP.iter().enumerate() {
            if let Some(v) = kv(body, name) {
                s.dsp[k].on = v == "1";
            }
            let mut key: String<12> = String::new();
            let _ = key.push_str(name);
            let _ = key.push_str("_level");
            if let Some(v) = kv(body, &key).and_then(|v| v.parse().ok()) {
                s.dsp[k].level = v;
            }
        }
        ch || *s != was
    });
}

/// A `transmit` status line.
pub fn on_transmit(body: &str) {
    update(|r| {
        let was = (r.rfpower, r.tunepower, r.max_power);
        if let Some(v) = kv(body, "rfpower").and_then(|v| v.parse().ok()) {
            r.rfpower = Some(v);
        }
        if let Some(v) = kv(body, "tunepower").and_then(|v| v.parse().ok()) {
            r.tunepower = Some(v);
        }
        if let Some(v) = kv(body, "max_power_level").and_then(|v| v.parse::<u8>().ok()) {
            r.max_power = v.max(1);
        }
        let now = (r.rfpower, r.tunepower, r.max_power);
        if now != was {
            log::info!("rig: radio says rfpower {:?} tunepower {:?} max {}", now.0, now.1, now.2);
        }
        now != was
    });
}

/// The slice the dial works on now.
pub fn set_active(i: Option<usize>) {
    update(|r| {
        let a = i.map(|i| i as u8);
        let ch = r.active != a;
        r.active = a;
        ch
    });
}

/// The menu changed something: show it at once, then ask the radio.
pub fn apply(s: Set) {
    update(|r| {
        let a = r.active.map(|i| i as usize);
        match s {
            Set::RfPower(w) => (r.rfpower, r.rf_set) = (Some(w), Some((w, embassy_time::Instant::now()))),
            Set::TunePower(w) => (r.tunepower, r.tune_set) = (Some(w), Some((w, embassy_time::Instant::now()))),
            _ => {
                let Some(sl) = a.map(|i| &mut r.slices[i]) else { return false };
                match s {
                    Set::Filter(lo, hi) => (sl.lo, sl.hi) = (lo, hi),
                    Set::RxAnt(i) => sl.rxant = i,
                    Set::TxAnt(i) => sl.txant = i,
                    Set::Agc(i) => sl.agc = i,
                    Set::DspOn(k, on) => sl.dsp[k as usize].on = on,
                    Set::DspLevel(k, l) => sl.dsp[k as usize].level = l,
                    _ => {}
                }
            }
        }
        true
    });
    let _ = super::CMDS.try_send(super::Cmd::Rig(s));
}

/// The command for `s` on slice `idx` (None: nothing to send).
pub fn command(s: Set, idx: usize, out: &mut String<64>) -> Option<()> {
    use core::fmt::Write as _;
    match s {
        Set::Filter(lo, hi) => write!(out, "filt {idx} {lo} {hi}"),
        Set::RxAnt(i) => write!(out, "slice set {idx} rxant={}", with(|r| String::<8>::try_from(ant(&r.ants, i).unwrap_or("")).unwrap_or_default())),
        Set::TxAnt(i) => write!(out, "slice set {idx} txant={}", with(|r| String::<8>::try_from(ant(&r.tx_ants, i).unwrap_or("")).unwrap_or_default())),
        Set::Agc(i) => write!(out, "slice set {idx} agc_mode={}", AGC.get(i as usize)?),
        Set::DspOn(k, on) => write!(out, "slice set {idx} {}={}", DSP.get(k as usize)?, on as u8),
        Set::DspLevel(k, l) => write!(out, "slice set {idx} {}_level={l}", DSP.get(k as usize)?),
        Set::RfPower(w) => write!(out, "transmit set rfpower={w}"),
        Set::TunePower(w) => write!(out, "transmit set tunepower={w}"),
    }
    .ok()?;
    // An antenna not in the list (the list changed under the menu).
    (!out.ends_with('=')).then_some(())
}

/// The filter after one knob step: the edge nearest the carrier stays (the
/// sidebands), a filter across it keeps its centre (CW, AM, FM). Steps of
/// 50 Hz under 1 kHz wide, 100 Hz to 4 kHz, then 500 Hz.
pub fn filter_step(lo: i16, hi: i16, dir: i32) -> (i16, i16) {
    let w = (hi as i32 - lo as i32).max(0);
    let step = if w < 1000 || (w == 1000 && dir < 0) {
        50
    } else if w < 4000 || (w == 4000 && dir < 0) {
        100
    } else {
        500
    };
    let nw = ((w + dir * step) / step * step).clamp(50, 12_000);
    let (lo, hi) = (lo as i32, hi as i32);
    let (nlo, nhi) = if lo >= 0 {
        (lo, lo + nw)
    } else if hi <= 0 {
        (hi - nw, hi)
    } else {
        let c = (lo + hi) / 2;
        (c - nw / 2, c - nw / 2 + nw)
    };
    (nlo as i16, nhi as i16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_steps() {
        assert_eq!(filter_step(100, 2800, 1), (100, 2900));
        assert_eq!(filter_step(-2800, -100, -1), (-2700, -100));
        assert_eq!(filter_step(-250, 250, 1), (-275, 275));
        assert_eq!(filter_step(100, 150, -1), (100, 150));
    }
}
