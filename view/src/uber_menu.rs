//! madpsy's menu and start-up chooser (UberSDR Dial v1.10.4,
//! `src/ui/menu.cpp` and `src/ui/screen_mode_select.cpp`), drawn as the
//! UberSDR screen is: whole, into the frame, with his sizes and colours.
//!
//! - The list: title at the top, rows of icon + title (+ the current value
//!   under it), scrolled by the knob; a Close row last.
//! - A setting's sheet: its title, its choices as round buttons in one or
//!   two rows, the current one filled; a round X at the bottom goes back.
//! - The chooser: a title, "How shall we start?", round choices side by
//!   side, the last one picked already highlighted.

use crate::lvfont::{LvFont, M12, M14, M16, M40, Surface, hex565};
use crate::uber_view::{ACCENT, ACCENT2, BAD, BG, DIM, EDGE, OK, PANEL, TEXT, rbox};

/// One row of the list.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    pub icon: &'a str,
    pub title: &'a str,
    /// The current value, shown under the title (`\n` = a line break in
    /// the sheet; shown as a space here).
    pub value: Option<&'a str>,
}

/// The list's box (his 252 x 250 at centre (0, 6), 25 px side padding).
pub const LIST_Y0: i32 = 61;
pub const LIST_Y1: i32 = 311;
const ROW_X: i32 = 79;
const ROW_W: i32 = 202;
const ROW_GAP: i32 = 6;

/// A row's height: one text line or two, plus 10 px padding top and bottom.
pub fn row_h(r: &Row) -> i32 {
    if r.value.is_some() { 2 * M16.line_height + 2 + 20 } else { M16.line_height + 20 }
}

/// Total height of the rows (for the scroll limit).
pub fn content_h(rows: &[Row]) -> i32 {
    rows.iter().map(|r| row_h(r) + ROW_GAP).sum::<i32>() - ROW_GAP
}

/// The row under (x, y), with the list scrolled by `scroll` px.
pub fn row_at(rows: &[Row], scroll: i32, x: i32, y: i32) -> Option<usize> {
    if !(ROW_X..ROW_X + ROW_W).contains(&x) || !(LIST_Y0..LIST_Y1).contains(&y) {
        return None;
    }
    let mut top = LIST_Y0 - scroll;
    for (i, r) in rows.iter().enumerate() {
        let h = row_h(r);
        if (top..top + h).contains(&y) {
            return Some(i);
        }
        top += h + ROW_GAP;
    }
    None
}

fn fill<S: Surface + ?Sized>(fb: &mut S) {
    let bg = hex565(BG);
    let (c0, c1) = fb.rows();
    let row = [bg; 360];
    for y in c0.max(0)..c1.min(360) {
        fb.put_row(y, &row);
    }
}

fn centre<S: Surface + ?Sized>(fb: &mut S, f: &LvFont, s: &str, cx: i32, y: i32, c: u32) {
    f.draw(fb, s, cx - f.width(s) / 2, y, hex565(c), 255);
}

/// Lines split at `\n`, each centred, the block centred on `cy`.
fn lines<S: Surface + ?Sized>(fb: &mut S, f: &LvFont, s: &str, cx: i32, cy: i32, c: u32) {
    let n = s.split('\n').count() as i32;
    let mut y = cy - n * f.line_height / 2;
    for l in s.split('\n') {
        centre(fb, f, l, cx, y, c);
        y += f.line_height;
    }
}

/// Clip to the list box, and to the left of x = `.1` (text stays inside
/// its row).
struct ListClip<'a, S: Surface + ?Sized>(&'a mut S, i32);

impl<S: Surface + ?Sized> Surface for ListClip<'_, S> {
    fn get(&self, x: i32, y: i32) -> u16 {
        self.0.get(x, y)
    }
    fn set(&mut self, x: i32, y: i32, c: u16) {
        if (LIST_Y0..LIST_Y1).contains(&y) && x < self.1 {
            self.0.set(x, y, c);
        }
    }
    fn rows(&self) -> (i32, i32) {
        let (a, b) = self.0.rows();
        (a.max(LIST_Y0), b.min(LIST_Y1))
    }
}

/// The menu list, scrolled by `scroll` px.
pub fn list<S: Surface + ?Sized>(fb: &mut S, title: &str, title_col: u32, rows: &[Row], scroll: i32) {
    fill(fb);
    centre(fb, &M14, title, 180, 26, title_col);
    let mut c = ListClip(fb, i32::MAX);
    let mut top = LIST_Y0 - scroll;
    // Text ends this far inside the row.
    let text_x1 = ROW_X + ROW_W - 10;
    for r in rows {
        let h = row_h(r);
        if top + h > LIST_Y0 && top < LIST_Y1 {
            c.1 = i32::MAX;
            // A 1 px border on the bottom side only (the theme's list button).
            rbox(&mut c, ROW_X, top, ROW_W, h, 12, EDGE, 255, None, 0);
            rbox(&mut c, ROW_X, top, ROW_W, h - 1, 12, PANEL, 255, None, 0);
            // Icons in a fixed column, so the titles line up.
            centre(&mut c, &M16, r.icon, ROW_X + 15 + 9, top + h / 2 - M16.line_height / 2, TEXT);
            let tx = ROW_X + 15 + 18 + 12;
            c.1 = text_x1;
            // A title "left\tright": the right part sits at the row's right
            // edge, dimmed (the receiver list's free places).
            let (title, right) = r.title.split_once('\t').unwrap_or((r.title, ""));
            if !right.is_empty() {
                let w = M14.width(right);
                M14.draw(&mut c, right, text_x1 - w, top + 11, hex565(DIM), 255);
                c.1 = text_x1 - w - 6;
            }
            let r = &Row { icon: r.icon, title, value: r.value };
            match r.value {
                Some(v) => {
                    M16.draw(&mut c, r.title, tx, top + 10, hex565(TEXT), 255);
                    c.1 = text_x1;
                    let mut one: heapless::String<32> = heapless::String::new();
                    for ch in v.chars() {
                        let _ = one.push(if ch == '\n' { ' ' } else { ch });
                    }
                    M16.draw(&mut c, &one, tx, top + 10 + M16.line_height + 2, hex565(DIM), 255);
                }
                None => M16.draw(&mut c, r.title, tx, top + 10, hex565(TEXT), 255),
            }
        }
        top += h + ROW_GAP;
    }
}

/// Where a sheet's choices sit: (centre x, centre y, size) each.
pub fn sheet_buttons(n: usize) -> heapless::Vec<(i32, i32, i32), 8> {
    let n = n.min(8) as i32;
    let rows = if n <= 3 { 1 } else { 2 };
    let per_row = [if rows == 1 { n } else { (n + 1) / 2 }, if rows == 1 { 0 } else { n / 2 }];
    let size = match n {
        0..=2 => 104,
        3 => 88,
        4 => 86,
        _ => 76,
    };
    let gap = if n <= 2 { 24 } else { 12 };
    let row_y = [if rows == 1 { 4 } else { -46 }, 50];
    let mut out = heapless::Vec::new();
    for r in 0..rows as usize {
        let m = per_row[r];
        let total = m * size + (m - 1) * gap;
        for c in 0..m {
            let _ = out.push((180 - total / 2 + size / 2 + c * (size + gap), 180 + row_y[r], size));
        }
    }
    out
}

/// The sheet's back button: centre and radius.
pub const BACK: (i32, i32, i32) = (180, 310, 22);

/// A setting's sheet: `cur` = the chosen one.
pub fn sheet<S: Surface + ?Sized>(fb: &mut S, title: &str, title_col: u32, choices: &[&str], cur: Option<usize>) {
    fill(fb);
    centre(fb, &M16, title, 180, 46, title_col);
    for (i, (cx, cy, size)) in sheet_buttons(choices.len()).into_iter().enumerate() {
        let on = cur == Some(i);
        rbox(fb, cx - size / 2, cy - size / 2, size, size, size / 2, ACCENT, if on { 255 } else { 25 }, Some(ACCENT), 2);
        lines(fb, &M14, choices[i], cx, cy, if on { BG } else { TEXT });
    }
    let (bx, by, br) = BACK;
    rbox(fb, bx - br, by - br, 2 * br, 2 * br, br, PANEL, 255, Some(EDGE), 2);
    centre(fb, &M16, "\u{f00d}", bx, by - M16.line_height / 2, DIM);
}

/// One choice on the start-up screen.
#[derive(Clone, Copy, Debug)]
pub struct Choice<'a> {
    pub icon: &'a str,
    pub title: &'a str,
    pub sub: &'a str,
    pub colour: u32,
}

/// Where the chooser's buttons sit: (centre x, centre y, size when not
/// chosen). Up to three side by side; four in two rows of two.
pub fn chooser_at(n: usize, i: usize) -> (i32, i32, i32) {
    match n {
        4 => (180 + (2 * (i as i32 % 2) - 1) * 56, if i < 2 { 150 } else { 252 }, 84),
        3 => (180 + (2 * i as i32 - 2) * 55, 186, 88),
        _ => (180 + (2 * i as i32 - (n as i32 - 1)) * 60, 186, 92),
    }
}

/// The start-up chooser: `sel` is highlighted (bigger, thicker ring).
pub fn chooser<S: Surface + ?Sized>(fb: &mut S, name: &str, choices: &[Choice], sel: usize) {
    fill(fb);
    let four = choices.len() >= 4;
    centre(fb, &M16, name, 180, if four { 34 } else { 56 }, TEXT);
    centre(fb, &M14, "How shall we start?", 180, if four { 62 } else { 86 }, DIM);
    for (i, c) in choices.iter().enumerate() {
        let on = i == sel;
        let (cx, cy, base) = chooser_at(choices.len(), i);
        let size = if on { base + 14 } else { base };
        rbox(fb, cx - size / 2, cy - size / 2, size, size, size / 2, c.colour, if on { 77 } else { 25 }, Some(if on { c.colour } else { EDGE }), if on { 4 } else { 2 });
        // Four: a smaller icon, to fit two rows.
        let icon: &LvFont = if four { &M16 } else { &M40 };
        let h = icon.line_height + 3 + 2 * M12.line_height + 3;
        let y = cy - h / 2;
        centre(fb, icon, c.icon, cx, y, c.colour);
        centre(fb, &M12, c.title, cx, y + icon.line_height + 3, TEXT);
        centre(fb, &M12, c.sub, cx, y + icon.line_height + 3 + M12.line_height + 3, DIM);
    }
    if four {
        return;
    }
    centre(fb, &M12, "Turn to choose  \u{2022}  tap to start", 180, 360 - 80 - M12.line_height, DIM);
}

/// The mic test's button: centre and size.
pub const MIC_BTN: (i32, i32, i32) = (180, 228, 92);

/// What the mic test is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicState {
    /// The mic didn't start (the reason is logged).
    Failed,
    Listening,
    Recording,
    Playing,
}

/// The mic test: the level now (dBFS, RMS over 100 ms), the peak, and a
/// record / play button.
pub fn mic_test<S: Surface + ?Sized>(fb: &mut S, rms: f32, peak: f32, state: MicState, secs: f32) {
    use core::fmt::Write as _;
    fill(fb);
    centre(fb, &M16, "Mic test", 180, 40, ACCENT2);
    let mut t: heapless::String<24> = heapless::String::new();
    if state == MicState::Failed {
        let _ = t.push_str("no mic");
    } else {
        let _ = write!(t, "{:.0} dB", rms.max(-99.0));
    }
    centre(fb, &M40, &t, 180, 66, TEXT);
    // Level bar, -80..0 dBFS; the peak a white tick, red at clipping.
    let (x0, w, y, h) = (70, 220, 126, 14);
    rbox(fb, x0, y, w, h, h / 2, PANEL, 255, Some(EDGE), 1);
    let pos = |db: f32| ((db.clamp(-80.0, 0.0) + 80.0) / 80.0 * w as f32) as i32;
    let lw = pos(rms);
    if lw > h {
        rbox(fb, x0, y, lw, h, h / 2, if peak > -3.0 { BAD } else { OK }, 255, None, 0);
    }
    let px = x0 + pos(peak).clamp(2, w - 3);
    rbox(fb, px - 1, y - 3, 3, h + 6, 1, TEXT, 255, None, 0);
    let mut c: heapless::String<40> = heapless::String::new();
    let _ = write!(c, "peak {:.0} dB", peak.max(-99.0));
    centre(fb, &M12, &c, 180, 150, DIM);
    // Record / play.
    let (bx, by, size) = MIC_BTN;
    let busy = matches!(state, MicState::Recording | MicState::Playing);
    let col = if state == MicState::Recording { BAD } else { ACCENT };
    rbox(fb, bx - size / 2, by - size / 2, size, size, size / 2, col, if busy { 255 } else { 25 }, Some(col), 2);
    let mut b: heapless::String<24> = heapless::String::new();
    match state {
        MicState::Recording => {
            let _ = write!(b, "Recording\n{secs:.1} s");
        }
        MicState::Playing => {
            let _ = b.push_str("Playing");
        }
        _ => {
            let _ = b.push_str("Record\n3 s");
        }
    }
    lines(fb, &M14, &b, bx, by, if busy { BG } else { TEXT });
    let (bx, by, br) = BACK;
    rbox(fb, bx - br, by - br, 2 * br, 2 * br, br, PANEL, 255, Some(EDGE), 2);
    centre(fb, &M16, "\u{f00d}", bx, by - M16.line_height / 2, DIM);
}
