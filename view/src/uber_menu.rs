//! madpsy's menu and start-up chooser (UberSDR Dial v1.10.4,
//! `src/ui/menu.cpp` and `src/ui/screen_mode_select.cpp`), drawn as the
//! UberSDR screen is: whole, into the frame, with his sizes and colours.
//!
//! - The list: a roller, as his receiver picker: the knob moves the
//!   chosen row; its value under it and a pill that does it.
//! - A setting's sheet: its title, its choices as round buttons in one or
//!   two rows, the current one filled; a round X at the bottom goes back.
//! - The chooser: a title, "How shall we start?", round choices side by
//!   side, the last one picked already highlighted.

use crate::lvfont::{LvFont, M12, M14, M16, M20, M40, Surface, hex565};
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

/// The lists are rollers, as madpsy's receiver picker
/// (`screen_picker.cpp`; Manoj, 2026-11-27: "look at how uber shows the
/// receiver list"): the chosen row in the middle in a cyan band, 20 px
/// white; the others 16 px dim above and below it, fading towards the
/// ends; the knob moves the band. Under it the row's value, its state
/// ("in use", "44/50") and a pill that does it.
const TITLE_Y: i32 = 30;
pub const ROLL_Y0: i32 = 50;
pub const ROLL_Y1: i32 = 232;
const ROLL_X: i32 = 35;
const ROLL_W: i32 = 290;
/// The band's centre, and the step from row to row (16 px line + 8).
const CY: i32 = (ROLL_Y0 + ROLL_Y1) / 2;
const PITCH: i32 = 18 + 8;
/// The band: the 20 px line + 8.
const BAND_H: i32 = 22 + 8;
/// Rows drawn each side of the band.
pub const SIDE: usize = 3;
const DETAIL_Y: i32 = 240;
const STATE_Y: i32 = 262;
/// The pill: centre x, top, width, height.
pub const PILL: (i32, i32, i32, i32) = (180, 282, 140, 44);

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

/// Clip to the roller's box.
struct RollClip<'a, S: Surface + ?Sized>(&'a mut S);

impl<S: Surface + ?Sized> Surface for RollClip<'_, S> {
    fn get(&self, x: i32, y: i32) -> u16 {
        self.0.get(x, y)
    }
    fn set(&mut self, x: i32, y: i32, c: u16) {
        if (ROLL_Y0..ROLL_Y1).contains(&y) && (ROLL_X..ROLL_X + ROLL_W).contains(&x) {
            self.0.set(x, y, c);
        }
    }
    fn rows(&self) -> (i32, i32) {
        let (a, b) = self.0.rows();
        (a.max(ROLL_Y0), b.min(ROLL_Y1))
    }
}

/// Where the row `d` rows from the band sits: its centre y.
fn row_cy(d: i32) -> i32 {
    CY + d * PITCH + d.signum() * (BAND_H - PITCH) / 2
}

/// Icon + title, cut with "..." to fit `w`.
fn label(r: &Row, f: &LvFont, w: i32) -> heapless::String<64> {
    let title = r.title.split('\t').next().unwrap_or("");
    let mut s: heapless::String<64> = heapless::String::new();
    if !r.icon.is_empty() {
        let _ = s.push_str(r.icon);
        let _ = s.push_str("  ");
    }
    for ch in title.chars() {
        if s.push(ch).is_err() {
            break;
        }
    }
    if f.width(&s) > w {
        while s.pop().is_some() && f.width(&s) + f.width("...") > w {}
        let _ = s.push_str("...");
    }
    s
}

/// A list as a roller. `rows[k]` is row `first + k` of a list of `total`
/// (a window of a long list, the receivers); `sel` is the chosen row (of
/// the whole list). `action` is the pill's text.
#[allow(clippy::too_many_arguments)]
pub fn roller<S: Surface + ?Sized>(
    fb: &mut S,
    title: &str,
    title_col: u32,
    rows: &[Row],
    first: usize,
    sel: usize,
    total: usize,
    action: &str,
) {
    fill(fb);
    centre(fb, &M14, title, 180, TITLE_Y, title_col);
    {
        let mut c = RollClip(fb);
        rbox(&mut c, ROLL_X, CY - BAND_H / 2, ROLL_W, BAND_H, 12, ACCENT, 51, None, 0);
        let looped = looped(first, rows.len(), total);
        for (k, r) in rows.iter().enumerate() {
            let mut d = (first + k) as i32 - sel as i32;
            // A list that loops: the rows past its end show before its start.
            if looped && d.unsigned_abs() as usize > SIDE {
                d -= d.signum() * total as i32;
            }
            if d.unsigned_abs() as usize > SIDE {
                continue;
            }
            let y = row_cy(d);
            if d == 0 {
                let l = label(r, &M20, ROLL_W - 24);
                M20.draw(&mut c, &l, 180 - M20.width(&l) / 2, y - M20.line_height / 2, hex565(TEXT), 255);
            } else {
                // Fainter towards the ends, so the way on is plain.
                let opa = [255, 230, 150, 80][d.unsigned_abs() as usize];
                let l = label(r, &M16, ROLL_W - 24);
                M16.draw(&mut c, &l, 180 - M16.width(&l) / 2, y - M16.line_height / 2, hex565(DIM), opa);
            }
        }
    }
    // The chosen row's value (one line; a sheet's "\n" is a space) and
    // its state.
    if let Some(r) = sel.checked_sub(first).and_then(|k| rows.get(k)) {
        if let Some(v) = r.value {
            let mut t: heapless::String<64> = heapless::String::new();
            for ch in v.chars().map(|c| if c == '\n' { ' ' } else { c }) {
                if t.push(ch).is_err() || M16.width(&t) > 250 {
                    t.pop();
                    break;
                }
            }
            centre(fb, &M16, &t, 180, DETAIL_Y, ACCENT);
        }
        if let Some((_, st)) = r.title.split_once('\t') {
            let col = if st == "full" { BAD } else { OK };
            centre(fb, &M12, st, 180, STATE_Y, col);
        }
    }
    let (px, py, pw, ph) = PILL;
    rbox(fb, px - pw / 2, py, pw, ph, ph / 2, ACCENT, 51, Some(ACCENT), 2);
    centre(fb, &M16, action, px, py + ph / 2 - M16.line_height / 2, ACCENT);
    pos_arc(fb, sel, total);
}

/// What a tap on the roller hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// A row (of the whole list): the band's does it, another one moves
    /// the band to it.
    Row(usize),
    /// The pill.
    Action,
    /// Inside the roller but on no row.
    Nothing,
    /// The title: close the menu.
    Outside,
}

/// A roller loops (the knob goes from the last row to the first) when it
/// has every row of the list and more rows than fit on the screen; a
/// shorter list loops too, but shows no rows past its ends.
pub fn looped(first: usize, rows: usize, total: usize) -> bool {
    first == 0 && rows == total && total > 2 * SIDE
}

/// The tap at (x, y) on a roller of `total` rows with `sel` chosen
/// (`looped`: see [`looped`]).
pub fn roller_hit(sel: usize, total: usize, x: i32, y: i32, looped: bool) -> Hit {
    let (px, py, pw, ph) = PILL;
    if (px - pw / 2 - 8..px + pw / 2 + 8).contains(&x) && (py - 6..py + ph + 10).contains(&y) {
        return Hit::Action;
    }
    if (ROLL_Y0..ROLL_Y1).contains(&y) {
        for d in -(SIDE as i32)..=SIDE as i32 {
            let h = if d == 0 { BAND_H } else { PITCH };
            if (row_cy(d) - h / 2..row_cy(d) + h / 2 + 1).contains(&y) {
                let mut i = sel as i32 + d;
                if looped {
                    i = i.rem_euclid(total as i32);
                }
                return if (0..total as i32).contains(&i) { Hit::Row(i as usize) } else { Hit::Nothing };
            }
        }
        return Hit::Nothing;
    }
    if y < ROLL_Y0 { Hit::Outside } else { Hit::Nothing }
}

/// Where the band is in the list: an arc on the right rim (as the HA
/// pages have), the whole list a dim track, the band's place in cyan.
pub fn pos_arc<S: Surface + ?Sized>(fb: &mut S, sel: usize, total: usize) {
    if total <= 1 {
        return;
    }
    let (y0, y1) = (70, 290);
    let span = y1 - y0;
    let len = (span / total as i32).max(18);
    let t0 = y0 + (span - len) * sel.min(total - 1) as i32 / (total as i32 - 1);
    let t1 = t0 + len;
    let (track, thumb) = (hex565(EDGE), hex565(ACCENT));
    let (r0, r1) = (170i32, 176i32);
    for y in y0..y1 {
        let dy = y - 180;
        let x0 = 180 + isqrt(r0 * r0 - dy * dy);
        let x1 = 180 + isqrt(r1 * r1 - dy * dy);
        let c = if (t0..t1).contains(&y) { thumb } else { track };
        for x in x0..=x1 {
            fb.set(x, y, c);
        }
    }
}

/// Integer square root (0 for negatives).
fn isqrt(v: i32) -> i32 {
    if v <= 0 {
        return 0;
    }
    let mut r = libm::sqrtf(v as f32) as i32;
    while r * r > v {
        r -= 1;
    }
    while (r + 1) * (r + 1) <= v {
        r += 1;
    }
    r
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

/// A value the knob changes (the RADIO menu's filter, DSP levels and
/// power): the title, the value big, a line under it, a bar for where it
/// is in its range, and a red note when it can't change now. A tap closes.
pub fn adjust<S: Surface + ?Sized>(fb: &mut S, title: &str, value: &str, sub: &str, frac: f32, note: Option<&str>) {
    fill(fb);
    centre(fb, &M16, title, 180, 46, ACCENT2);
    centre(fb, &M40, value, 180, 92, TEXT);
    centre(fb, &M14, sub, 180, 146, DIM);
    let (x0, w, y, h) = (70, 220, 184, 14);
    rbox(fb, x0, y, w, h, h / 2, PANEL, 255, Some(EDGE), 1);
    let lw = (frac.clamp(0.0, 1.0) * w as f32) as i32;
    if lw > h {
        rbox(fb, x0, y, lw, h, h / 2, ACCENT, 255, None, 0);
    }
    centre(fb, &M12, "turn the knob   tap to close", 180, 212, DIM);
    if let Some(n) = note {
        centre(fb, &M14, n, 180, 244, BAD);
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
/// chosen). Up to three side by side; four in two rows of two; five as two
/// over three.
pub fn chooser_at(n: usize, i: usize) -> (i32, i32, i32) {
    match n {
        // Five: the Flex two over the three receivers / controllers.
        5 if i < 2 => (180 + (2 * i as i32 - 1) * 52, 140, 84),
        5 => (180 + (i as i32 - 3) * 92, 240, 84),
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

// ---------------------------------------------------------------- music

/// What the music player is doing (`src/media.rs`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MusicState {
    Scanning,
    NoCard,
    Empty,
    Stopped,
    Playing,
    Paused,
}

/// The music player's screen.
pub struct MusicView<'a> {
    pub state: MusicState,
    /// The track's name (its file name; the extension is left off here).
    pub track: &'a str,
    /// Under the name: "3 of 12", or why something failed.
    pub sub: &'a str,
    pub pos_ms: u32,
    /// 0 = not known.
    pub len_ms: u32,
    pub volume: u32,
}

/// Previous, play / pause, next: centre x, y and radius.
pub const MUSIC_PREV: (i32, i32, i32) = (106, 220, 26);
pub const MUSIC_PLAY: (i32, i32, i32) = (180, 220, 36);
pub const MUSIC_NEXT: (i32, i32, i32) = (254, 220, 26);
/// The name: a tap opens the track list (or looks at the card again).
pub const MUSIC_NAME_Y: core::ops::Range<i32> = 56..136;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MusicHit {
    Prev,
    Play,
    Next,
    Name,
    Back,
    Nothing,
}

pub fn music_hit(x: i32, y: i32) -> MusicHit {
    let near = |(cx, cy, r): (i32, i32, i32), slack: i32| (x - cx).pow(2) + (y - cy).pow(2) <= (r + slack).pow(2);
    let (_, by, br) = BACK;
    if near(MUSIC_PLAY, 8) {
        MusicHit::Play
    } else if near(MUSIC_PREV, 10) {
        MusicHit::Prev
    } else if near(MUSIC_NEXT, 10) {
        MusicHit::Next
    } else if near(BACK, 12) || y > by + br {
        MusicHit::Back
    } else if MUSIC_NAME_Y.contains(&y) {
        MusicHit::Name
    } else {
        MusicHit::Nothing
    }
}

/// "m:ss".
fn mmss(ms: u32) -> heapless::String<8> {
    use core::fmt::Write as _;
    let s = ms / 1000;
    let mut t = heapless::String::new();
    let _ = write!(t, "{}:{:02}", s / 60, s % 60);
    t
}

/// `s` in at most two lines of `w` px (broken at spaces where it can), the
/// second cut with "..." if it still doesn't fit.
fn two_lines(f: &LvFont, s: &str, w: i32) -> heapless::String<80> {
    let mut out: heapless::String<80> = heapless::String::new();
    let mut line: heapless::String<64> = heapless::String::new();
    let mut second = false;
    for word in s.split(' ') {
        let mut cand = line.clone();
        if !cand.is_empty() {
            let _ = cand.push(' ');
        }
        let _ = cand.push_str(word);
        if f.width(&cand) <= w || line.is_empty() && !second {
            line = cand;
            if !second && f.width(&line) > w {
                // One long word: break it where it overflows.
                let mut head: heapless::String<64> = heapless::String::new();
                let mut rest: heapless::String<64> = heapless::String::new();
                for ch in line.chars() {
                    if rest.is_empty() && f.width(&head) + f.width(ch.encode_utf8(&mut [0; 4])) <= w {
                        let _ = head.push(ch);
                    } else {
                        let _ = rest.push(ch);
                    }
                }
                let _ = out.push_str(&head);
                let _ = out.push('\n');
                second = true;
                line = rest;
            }
        } else if !second {
            let _ = out.push_str(&line);
            let _ = out.push('\n');
            second = true;
            line.clear();
            let _ = line.push_str(word);
        } else {
            let _ = line.push(' ');
            let _ = line.push_str(word);
        }
    }
    if f.width(&line) > w {
        while line.pop().is_some() && f.width(&line) + f.width("...") > w {}
        let _ = line.push_str("...");
    }
    let _ = out.push_str(&line);
    out
}

/// The player: the track's name, where it is, previous / play / next, the
/// volume (the knob), and the round X back to the menu. With no card or no
/// music the name says so and the buttons are greyed.
pub fn music<S: Surface + ?Sized>(fb: &mut S, v: &MusicView) {
    use core::fmt::Write as _;
    fill(fb);
    centre(fb, &M16, "\u{f001}  Music", 180, 34, ACCENT2);
    let ready = matches!(v.state, MusicState::Stopped | MusicState::Playing | MusicState::Paused);
    let (name, col): (&str, u32) = match v.state {
        MusicState::Scanning => ("Reading the card...", DIM),
        MusicState::NoCard => ("No card", TEXT),
        MusicState::Empty => ("No music on the card", TEXT),
        _ => (v.track, TEXT),
    };
    let name = two_lines(&M20, name, 270);
    lines(fb, &M20, &name, 180, 92, col);
    centre(fb, &M12, v.sub, 180, 124, if ready { DIM } else { BAD });

    // Where the track is.
    let (x0, w, y, h) = (74, 212, 148, 6);
    rbox(fb, x0, y, w, h, h / 2, PANEL, 255, Some(EDGE), 1);
    if ready && v.len_ms > 0 {
        let fw = (v.pos_ms.min(v.len_ms) as u64 * w as u64 / v.len_ms as u64) as i32;
        if fw >= h {
            rbox(fb, x0, y, fw, h, h / 2, ACCENT, 255, None, 0);
        }
    }
    if ready {
        let el = mmss(v.pos_ms);
        M12.draw(fb, &el, x0, y + 12, hex565(DIM), 255);
        if v.len_ms > 0 {
            let tl = mmss(v.len_ms);
            M12.draw(fb, &tl, x0 + w - M12.width(&tl), y + 12, hex565(DIM), 255);
        }
    }

    // Previous, play / pause, next (greyed with nothing to play).
    let playing = v.state == MusicState::Playing;
    let icol = if ready { TEXT } else { EDGE };
    for (b, icon, font) in [(MUSIC_PREV, "\u{f048}", &M20), (MUSIC_NEXT, "\u{f051}", &M20)] {
        let (cx, cy, r) = b;
        rbox(fb, cx - r, cy - r, 2 * r, 2 * r, r, PANEL, 255, Some(EDGE), 2);
        centre(fb, font, icon, cx, cy - font.line_height / 2, icol);
    }
    let (cx, cy, r) = MUSIC_PLAY;
    let pcol = if ready { ACCENT } else { EDGE };
    rbox(fb, cx - r, cy - r, 2 * r, 2 * r, r, pcol, if playing { 255 } else { 25 }, Some(pcol), 2);
    let icon = if playing { "\u{f04c}" } else { "\u{f04b}" };
    // The play triangle looks centred a little right of its box.
    let nudge = if playing { 0 } else { 3 };
    centre(fb, &M20, icon, cx + nudge, cy - M20.line_height / 2, if playing { BG } else { icol });

    // The volume, which the knob sets.
    let mut t: heapless::String<16> = heapless::String::new();
    let _ = write!(t, "\u{f028}  {} %", v.volume);
    centre(fb, &M14, &t, 180, 264, DIM);

    let (bx, by, br) = BACK;
    rbox(fb, bx - br, by - br, 2 * br, 2 * br, br, PANEL, 255, Some(EDGE), 2);
    centre(fb, &M16, "\u{f00d}", bx, by - M16.line_height / 2, DIM);
}
