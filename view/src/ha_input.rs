//! What the knob and taps do on the HA pages. Plain logic: it changes
//! [`HaUi`] and returns the [`Action`] to send to HA, if any. Timers (the
//! prompt closing after 5 s, an opened item closing when idle) stay in the
//! firmware.

use heapless::String;

use crate::{
    ha_view::{Ask, HaUi, Open, PILL_H, PILL_Y, Prompt, ROW_H, ROW_Y0, ROWS, heading_of, lightning, rows},
    model::{Entity, HaLink, HaState, Kind},
};

/// Something to send to HA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Toggle, run or press the entity, by its kind.
    Tap(String<64>),
    /// Set an input_number (and run its GO script).
    Set(String<64>, i32),
    /// Run the STOP script of a rotator target.
    Stop(String<64>),
    /// Light brightness in percent (0 = off).
    Dim(String<64>, u8),
}

// Must match ha_view's layout.
const PROMPT_BTN_Y: i32 = 84 + 96;

fn first_row(n: usize, sel: usize) -> usize {
    if n <= ROWS { 0 } else { sel.saturating_sub(1).min(n - ROWS) }
}

impl HaUi {
    fn page_of(&self, h: &HaState) -> usize {
        self.page.min(h.pages.len().saturating_sub(1))
    }

    /// Close prompts and opened items, e.g. when leaving the HA page.
    pub fn reset(&mut self) {
        self.open = None;
        self.prompt = None;
    }

    /// Go `dir` pages on (wraps).
    pub fn turn_page(&mut self, h: &HaState, dir: i32) {
        let n = h.pages.len().max(1) as i32;
        self.page = (self.page_of(h) as i32 + dir).rem_euclid(n) as usize;
        self.sel = 0;
        self.reset();
    }

    /// One knob detent. `mult` grows with spin speed (1, 4, 10).
    pub fn knob(&mut self, h: &HaState, dir: i32, mult: i32) -> Option<Action> {
        if let Some(p) = self.prompt.as_mut() {
            p.yes = dir > 0;
            return None;
        }
        if let Some(o) = self.open.as_mut() {
            let e = h.find(&o.id)?;
            if e.is_compass() {
                let n = e.num?;
                let span = n.max - n.min + n.step;
                let v = o.value + dir * n.step * mult;
                o.value = if span == 360 { n.min + (v - n.min).rem_euclid(span) } else { v.clamp(n.min, n.max) };
                o.dirty = true;
                return None;
            }
            o.value = (o.value + dir * 5 * mult.min(4)).clamp(0, 100);
            return Some(Action::Dim(o.id.clone(), o.value as u8));
        }
        let page = self.page_of(h);
        let n = if h.is_lightning(page) { 2 } else { rows(h, page).len() };
        if n > 0 {
            self.sel = (self.sel.min(n - 1) as i32 + dir).rem_euclid(n as i32) as usize;
        }
        None
    }

    /// A tap at (x, y) in the HA area (above the page bar).
    pub fn tap(&mut self, h: &HaState, x: i32, y: i32) -> Option<Action> {
        if let Some(p) = self.prompt.take() {
            let yes = if (PROMPT_BTN_Y - 8..PROMPT_BTN_Y + 52).contains(&y) { x >= 180 } else { p.yes };
            if !yes {
                return None;
            }
            return Some(match p.ask {
                Ask::Tap => Action::Tap(p.id),
                Ask::Go(v) => Action::Set(p.id, v),
                Ask::Stop => Action::Stop(p.id),
            });
        }
        // The page switcher pill (and the band around it). The arrows' own
        // zones reach into the first row at the sides: a finger on an arrow
        // lands 20-30 px low and hit the top row instead (Manoj, 2026-11-25).
        let arrow_zone = y < ROW_Y0 + 32 && !(110..250).contains(&x);
        if y < PILL_Y + PILL_H as i32 || arrow_zone {
            if self.open.take().is_none() {
                self.turn_page(h, if x < 180 { -1 } else { 1 });
            }
            return None;
        }
        if h.link != HaLink::Up && h.link != HaLink::Down {
            return None;
        }
        let page = self.page_of(h);

        if let Some(o) = self.open.as_mut() {
            let e = h.find(&o.id)?;
            if e.is_compass() {
                if o.dirty {
                    o.dirty = false;
                    return Some(Action::Set(o.id.clone(), o.value));
                }
                let moving = heading_of(h, page).and_then(|x| x.value()).is_some_and(|hd| {
                    let d = (hd - e.value().unwrap_or(hd)).rem_euclid(360);
                    d.min(360 - d) > 3
                });
                if moving && e.num.is_some_and(|n| n.stop) {
                    return Some(Action::Stop(o.id.clone()));
                }
                return None;
            }
            // Light: on / off. Off -> back to its last level (or full).
            o.value = if o.value > 0 { 0 } else { e.pct().filter(|p| *p > 0).unwrap_or(100) as i32 };
            return Some(Action::Dim(o.id.clone(), o.value as u8));
        }

        if h.is_lightning(page) {
            let l = lightning(h, page);
            let which = if (160..250).contains(&y) { usize::from(x >= 180) } else { self.sel.min(1) };
            self.sel = which;
            let (act, state) = if which == 0 { (l.ant_act, l.ant) } else { (l.byp_act, l.byp) };
            let act = act?;
            let on = state.is_some_and(|e| e.is_on());
            // HA's own name for what is switched (never one of ours).
            let title = state.map(|e| e.name.clone()).unwrap_or_else(|| act.name.clone());
            self.prompt = Some(Prompt {
                id: act.id.clone(),
                ask: Ask::Tap,
                title,
                question: (if on { "turn OFF?" } else { "turn ON?" }).try_into().unwrap_or_default(),
                yes: false,
            });
            return None;
        }

        let r = rows(h, page);
        // The gap under the header is dead space (a near miss of the arrows
        // must not act on a row).
        if r.is_empty() || y < ROW_Y0 {
            return None;
        }
        // The row under the finger, else the highlighted one.
        let first = first_row(r.len(), self.sel.min(r.len() - 1));
        let slot = (y - ROW_Y0).div_euclid(ROW_H);
        if (0..ROWS as i32).contains(&slot) && first + (slot as usize) < r.len() {
            self.sel = first + slot as usize;
        }
        let e = &h.entities[r[self.sel.min(r.len() - 1)] as usize];
        self.act_on(e)
    }

    fn act_on(&mut self, e: &Entity) -> Option<Action> {
        if e.is_compass() {
            let v = e.value().unwrap_or(0);
            self.open = Some(Open { id: e.id.clone(), value: v, dirty: false });
            return None;
        }
        if e.level.is_some() {
            // Dimmable light: open it; the knob dims at once.
            let v = if e.is_on() { e.pct().unwrap_or(100) as i32 } else { 0 };
            self.open = Some(Open { id: e.id.clone(), value: v, dirty: false });
            return None;
        }
        if e.unavailable() && e.kind == Kind::Toggle {
            return None;
        }
        match e.kind {
            Kind::ReadOnly | Kind::Number => None,
            _ if e.confirm => {
                let q = match e.kind {
                    Kind::Toggle if e.is_on() => "turn OFF?",
                    Kind::Toggle => "turn ON?",
                    Kind::Press => "press it?",
                    _ => "run it?",
                };
                self.prompt = Some(Prompt {
                    id: e.id.clone(),
                    ask: Ask::Tap,
                    title: crate::model::ascii(&e.name),
                    question: q.try_into().unwrap_or_default(),
                    yes: false,
                });
                None
            }
            _ => Some(Action::Tap(e.id.clone())),
        }
    }

    /// Long press: back out of a prompt or an opened item.
    pub fn long(&mut self) {
        self.reset();
    }

    /// Bring an opened light's level back in line with HA (call when the
    /// knob has been still for a while).
    pub fn sync(&mut self, h: &HaState) {
        if let Some(o) = self.open.as_mut()
            && let Some(e) = h.find(&o.id)
            && !e.is_compass()
        {
            o.value = if e.is_on() { e.pct().unwrap_or(100) as i32 } else { 0 };
        }
    }
}
