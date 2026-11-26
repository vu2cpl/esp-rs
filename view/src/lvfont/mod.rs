//! LVGL's built-in Montserrat fonts (4 bpp, anti-aliased), converted from
//! LVGL 9.2.2's sources by `tools/lvfont/convert.py`, and a raw RGB565
//! surface to draw them on with blending. Used by the UberSDR screen, which
//! copies madpsy's UberSDR Dial (an LVGL app): same glyphs, same advances
//! and kerning, same placement rules.

mod m12;
mod m14;
mod m16;
mod m20;
mod m40;
mod m48;

pub use m12::M12;
pub use m14::M14;
pub use m16::M16;
pub use m20::M20;
pub use m40::M40;
pub use m48::M48;

/// One glyph: bitmap index, advance (1/16 px), box w/h, offset x/y.
#[derive(Clone, Copy)]
pub struct G(pub u32, pub u16, pub u8, pub u8, pub i8, pub i8);

pub struct LvFont {
    pub line_height: i32,
    pub base_line: i32,
    pub kern_scale: i32,
    pub bitmap: &'static [u8],
    pub glyphs: &'static [G],
    /// (first code point, count, first glyph id).
    pub ranges: &'static [(u32, u32, u16)],
    /// (code point, glyph id), sorted.
    pub sparse: &'static [(u32, u16)],
    pub kern_left: &'static [u8],
    pub kern_right: &'static [u8],
    pub kern_values: &'static [i8],
    pub right_classes: usize,
}

/// A raw RGB565 surface (native-endian values) with read-back, so text and
/// translucent fills can blend over what is already there.
pub trait Surface {
    fn get(&self, x: i32, y: i32) -> u16;
    fn set(&mut self, x: i32, y: i32, c: u16);
    /// A whole row of 360 pixels (the frame overrides this with word writes).
    fn put_row(&mut self, y: i32, row: &[u16]) {
        for (x, &c) in row.iter().enumerate() {
            self.set(x as i32, y, c);
        }
    }
    /// The rows drawing may touch, `y0..y1` (a clip; see [`Clip`]).
    fn rows(&self) -> (i32, i32) {
        (0, 360)
    }
    /// A whole row of big-endian pixels (the frame's own byte order; the
    /// frame overrides this with a straight copy).
    fn put_row_be(&mut self, y: i32, row: &[u16]) {
        let mut v = [0u16; 360];
        for (o, &c) in v.iter_mut().zip(row) {
            *o = c.swap_bytes();
        }
        self.put_row(y, &v[..row.len().min(360)]);
    }
}

pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xF8) << 8) | ((g as u16 & 0xFC) << 3) | (b as u16 >> 3)
}

pub const fn hex565(v: u32) -> u16 {
    rgb565((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `a` over `b`, weighted `t`/256 (t = 0..=256), channel by channel (as the
/// UberSDR dial's `blend565`).
pub fn blend(a: u16, b: u16, t: u32) -> u16 {
    let ch = |s: u16, m: u16| -> (u32, u32) { (((a >> s) & m) as u32, ((b >> s) & m) as u32) };
    let mix = |(x, y): (u32, u32)| (x * t + y * (256 - t) + 128) >> 8;
    let r = mix(ch(11, 0x1f)) as u16;
    let g = mix(ch(5, 0x3f)) as u16;
    let bl = mix(ch(0, 0x1f)) as u16;
    (r << 11) | (g << 5) | bl
}

/// LVGL's compositing of a UI pixel of opacity `a` (0..=255) over `bg`.
pub fn over(fg: u16, bg: u16, a: u32) -> u16 {
    if a >= 250 {
        return fg;
    }
    if a == 0 {
        return bg;
    }
    let mix = |s: u16, m: u16| -> u16 {
        let (f, b) = (((fg >> s) & m) as u32, ((bg >> s) & m) as u32);
        (((f * a + b * (255 - a) + 127) / 255) as u16) << s
    };
    mix(11, 0x1f) | mix(5, 0x3f) | mix(0, 0x1f)
}

impl LvFont {
    pub fn glyph_id(&self, cp: u32) -> Option<usize> {
        for &(s, n, g0) in self.ranges {
            if cp >= s && cp < s + n {
                return Some((g0 as u32 + cp - s) as usize);
            }
        }
        self.sparse.binary_search_by_key(&cp, |e| e.0).ok().map(|i| self.sparse[i].1 as usize)
    }

    fn kern(&self, l: usize, r: usize) -> i32 {
        let (a, b) = (self.kern_left.get(l).copied().unwrap_or(0), self.kern_right.get(r).copied().unwrap_or(0));
        if a == 0 || b == 0 {
            return 0;
        }
        let v = self.kern_values.get((a as usize - 1) * self.right_classes + (b as usize - 1)).copied().unwrap_or(0);
        (v as i32 * self.kern_scale) >> 4
    }

    /// Pen advance of `cp` followed by `next`, in whole pixels (LVGL's rule).
    fn advance(&self, gid: usize, next: Option<usize>) -> i32 {
        let k = next.map(|n| self.kern(gid, n)).unwrap_or(0);
        (self.glyphs[gid].1 as i32 + k + 8) >> 4
    }

    /// Width of `s` in pixels, kerned (LVGL's label width).
    pub fn width(&self, s: &str) -> i32 {
        let ids = s.chars().filter_map(|c| self.glyph_id(c as u32));
        let mut w = 0;
        let mut prev: Option<usize> = None;
        for g in ids {
            if let Some(p) = prev {
                w += self.advance(p, Some(g));
            }
            prev = Some(g);
        }
        if let Some(p) = prev {
            w += self.advance(p, None);
        }
        w
    }

    /// Draw `s` with its label box's top-left at (x, y) (box height =
    /// `line_height`), in colour `c` at opacity `opa` (0..=255).
    pub fn draw<S: Surface + ?Sized>(&self, fb: &mut S, s: &str, x: i32, y: i32, c: u16, opa: u32) {
        let base = y + self.line_height - self.base_line;
        let ids: heapless_ids::Ids = s.chars().filter_map(|ch| self.glyph_id(ch as u32)).collect();
        let mut pen = x;
        for (i, &g) in ids.iter().enumerate() {
            self.glyph(fb, g, pen, base, c, opa);
            pen += self.advance(g, ids.get(i + 1).copied());
        }
    }

    fn glyph<S: Surface + ?Sized>(&self, fb: &mut S, gid: usize, pen: i32, base: i32, c: u16, opa: u32) {
        let G(bi, _, bw, bh, ox, oy) = self.glyphs[gid];
        let (bw, bh) = (bw as i32, bh as i32);
        let x0 = pen + ox as i32;
        let y0 = base - bh - oy as i32;
        let (c0, c1) = fb.rows();
        for r in (c0 - y0).max(0)..bh.min(c1 - y0) {
            for col in 0..bw {
                let n = (r * bw + col) as usize;
                let byte = self.bitmap[bi as usize + n / 2];
                let a4 = if n % 2 == 0 { byte >> 4 } else { byte & 0x0f } as u32;
                if a4 == 0 {
                    continue;
                }
                let a = a4 * 17 * opa / 255;
                let (px, py) = (x0 + col, y0 + r);
                if !(0..360).contains(&px) || !(0..360).contains(&py) {
                    continue;
                }
                let bg = fb.get(px, py);
                fb.set(px, py, over(c, bg, a));
            }
        }
    }
}

/// Drawing limited to rows `y0..y1` of `s`, for partial redraws.
pub struct Clip<'a, S: Surface + ?Sized> {
    pub s: &'a mut S,
    pub y0: i32,
    pub y1: i32,
}

impl<S: Surface + ?Sized> Surface for Clip<'_, S> {
    fn get(&self, x: i32, y: i32) -> u16 {
        self.s.get(x, y)
    }
    fn set(&mut self, x: i32, y: i32, c: u16) {
        if y >= self.y0 && y < self.y1 {
            self.s.set(x, y, c);
        }
    }
    fn put_row(&mut self, y: i32, row: &[u16]) {
        if y >= self.y0 && y < self.y1 {
            self.s.put_row(y, row);
        }
    }
    fn put_row_be(&mut self, y: i32, row: &[u16]) {
        if y >= self.y0 && y < self.y1 {
            self.s.put_row_be(y, row);
        }
    }
    fn rows(&self) -> (i32, i32) {
        (self.y0, self.y1)
    }
}

/// A short list of glyph ids without an allocator.
mod heapless_ids {
    pub struct Ids {
        v: [usize; 48],
        n: usize,
    }
    impl Ids {
        pub fn iter(&self) -> core::slice::Iter<'_, usize> {
            self.v[..self.n].iter()
        }
        pub fn get(&self, i: usize) -> Option<&usize> {
            self.v[..self.n].get(i)
        }
    }
    impl FromIterator<usize> for Ids {
        fn from_iter<T: IntoIterator<Item = usize>>(it: T) -> Self {
            let mut s = Ids { v: [0; 48], n: 0 };
            for x in it {
                if s.n < 48 {
                    s.v[s.n] = x;
                    s.n += 1;
                }
            }
            s
        }
    }
}
