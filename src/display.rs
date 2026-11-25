//! ST77916 360x360 round panel over QSPI, plus a PSRAM framebuffer that
//! `embedded-graphics` draws into.
//!
//! QSPI framing (same as ESP-IDF `esp_lcd_st77916`, see docs/hardware.md):
//! - register write: opcode 0x02 on 1 line, 24-bit address `00 CMD 00`,
//!   parameters on 1 line;
//! - pixel write: opcode 0x32 on 1 line, address `00 2C 00` for the first
//!   chunk and `00 3C 00` to continue, RGB565 big-endian pixels on 4 lines.

use core::convert::Infallible;

use embedded_graphics::{pixelcolor::Rgb565, prelude::*, primitives::Rectangle};
use esp_hal::{
    Blocking,
    delay::Delay,
    gpio::Output,
    ledc::{LowSpeed, channel::{Channel, ChannelIFace}},
    spi::master::{Address, Command, DataMode, SpiDma},
};

use crate::st77916_init;

pub const W: usize = 360;
pub const H: usize = 360;
pub const FB_BYTES: usize = W * H * 2;

/// Bytes per DMA transaction. Must not exceed the TX DMA buffer handed to the
/// SPI bus in main.rs (`dma_buffers!(.., DMA_CHUNK)`).
pub const DMA_CHUNK: usize = 32_400; // 45 full rows

pub struct Panel {
    spi: SpiDma<'static, Blocking>,
    rst: Output<'static>,
    /// Backlight PWM (LEDC on GPIO21), duty in percent.
    bl: Backlight,
}

/// The backlight's LEDC channel. It refers to its timer through a `&dyn`,
/// which isn't `Sync`, so the channel isn't `Send`; the panel moves to the
/// second core once and is the only user of both.
pub struct Backlight(pub Channel<'static, LowSpeed>);
// SAFETY: one owner (the panel); the timer is configured before and never
// touched again.
unsafe impl Send for Backlight {}

impl Panel {
    pub fn new(spi: SpiDma<'static, Blocking>, rst: Output<'static>, bl: Backlight) -> Self {
        Self { spi, rst, bl }
    }

    fn cmd(&mut self, cmd: u8, data: &[u8]) {
        let r = self.spi.half_duplex_write(
            DataMode::Single,
            Command::_8Bit(0x02, DataMode::Single),
            Address::_24Bit((cmd as u32) << 8, DataMode::Single),
            0,
            data,
        );
        if let Err(e) = r {
            log::warn!("lcd cmd {cmd:#04x}: {e:?}");
        }
    }

    /// Hardware reset, vendor init table, RGB565, inversion on, sleep out,
    /// display on. Leaves the backlight off; call [`Panel::backlight`] after
    /// the first frame so the panel's power-on noise is never seen.
    pub fn init(&mut self) {
        let delay = Delay::new();
        let _ = self.bl.0.set_duty(0);
        self.rst.set_high();
        delay.delay_millis(10);
        self.rst.set_low();
        delay.delay_millis(10);
        self.rst.set_high();
        delay.delay_millis(120);

        for (cmd, data) in st77916_init::INIT {
            self.cmd(*cmd, data);
        }
        self.cmd(0x3A, &[0x55]); // COLMOD: RGB565
        self.cmd(0x21, &[]); // INVON: the panel is wired inverted
        self.cmd(0x36, &[0x00]); // MADCTL: factory orientation, no mirroring
        self.cmd(0x11, &[]); // sleep out
        delay.delay_millis(120);
        self.cmd(0x29, &[]); // display on
        delay.delay_millis(20);
    }

    pub fn backlight(&mut self, on: bool) {
        self.brightness(if on { 100 } else { 0 });
    }

    /// Panel off and asleep (before deep sleep).
    pub fn sleep_in(&mut self) {
        self.brightness(0);
        self.cmd(0x28, &[]); // display off
        self.cmd(0x10, &[]); // sleep in
    }

    /// Backlight level, percent (0 = off).
    pub fn brightness(&mut self, pct: u8) {
        let _ = self.bl.0.set_duty(pct.min(100));
    }

    fn window(&mut self, x0: u16, y0: u16, x1: u16, y1: u16) {
        self.cmd(0x2A, &[(x0 >> 8) as u8, x0 as u8, (x1 >> 8) as u8, x1 as u8]);
        self.cmd(0x2B, &[(y0 >> 8) as u8, y0 as u8, (y1 >> 8) as u8, y1 as u8]);
    }

    /// Send rows `y0..y1` (exclusive) of the framebuffer to the panel.
    pub fn flush_rows(&mut self, fb: &Frame, y0: usize, y1: usize) {
        let y1 = y1.min(H);
        if y0 >= y1 {
            return;
        }
        self.window(0, y0 as u16, (W - 1) as u16, (y1 - 1) as u16);
        let bytes = &fb.buf[y0 * W * 2..y1 * W * 2];
        let mut first = true;
        for chunk in bytes.chunks(DMA_CHUNK) {
            let ramwr = if first { 0x2C } else { 0x3C };
            first = false;
            if let Err(e) = self.spi.half_duplex_write(
                DataMode::Quad,
                Command::_8Bit(0x32, DataMode::Single),
                Address::_24Bit(ramwr << 8, DataMode::Single),
                0,
                chunk,
            ) {
                log::warn!("lcd pixels: {e:?}");
                return;
            }
        }
    }

    pub fn flush(&mut self, fb: &Frame) {
        self.flush_rows(fb, 0, H);
    }
}

/// 360x360 RGB565 framebuffer, stored big-endian (the panel's byte order) so
/// a flush is a straight copy.
pub struct Frame {
    buf: &'static mut [u8],
}

impl Frame {
    /// `buf` must be at least [`FB_BYTES`] long (it lives in PSRAM).
    pub fn new(buf: &'static mut [u8]) -> Self {
        assert!(buf.len() >= FB_BYTES);
        Self { buf: &mut buf[..FB_BYTES] }
    }

    #[inline]
    fn put(&mut self, x: usize, y: usize, raw: u16) {
        let i = (y * W + x) * 2;
        self.buf[i] = (raw >> 8) as u8;
        self.buf[i + 1] = raw as u8;
    }
}

impl dial_view::lvfont::Surface for Frame {
    #[inline]
    fn get(&self, x: i32, y: i32) -> u16 {
        if x < 0 || y < 0 || x as usize >= W || y as usize >= H {
            return 0;
        }
        let i = (y as usize * W + x as usize) * 2;
        ((self.buf[i] as u16) << 8) | self.buf[i + 1] as u16
    }
    #[inline]
    fn set(&mut self, x: i32, y: i32, c: u16) {
        if x >= 0 && y >= 0 && (x as usize) < W && (y as usize) < H {
            self.put(x as usize, y as usize, c);
        }
    }
    /// One full row, big-endian, written as 32-bit words (PSRAM is slow per
    /// access).
    fn put_row(&mut self, y: i32, row: &[u16]) {
        if y < 0 || y as usize >= H || row.len() < W {
            return;
        }
        let a = y as usize * W * 2;
        let (pre, mid, post) = unsafe { self.buf[a..a + W * 2].align_to_mut::<u32>() };
        if !pre.is_empty() || !post.is_empty() {
            for (x, &c) in row.iter().take(W).enumerate() {
                self.put(x, y as usize, c);
            }
            return;
        }
        for (i, w) in mid.iter_mut().enumerate() {
            let (p0, p1) = (row[2 * i], row[2 * i + 1]);
            *w = u32::from_ne_bytes([(p0 >> 8) as u8, p0 as u8, (p1 >> 8) as u8, p1 as u8]);
        }
    }
    /// Big-endian already: a straight copy.
    fn put_row_be(&mut self, y: i32, row: &[u16]) {
        if y < 0 || y as usize >= H || row.len() < W {
            return;
        }
        let a = y as usize * W * 2;
        // SAFETY: u16 -> bytes of the same memory; the values were stored
        // byte-swapped, so in memory they are already big-endian.
        let src = unsafe { core::slice::from_raw_parts(row.as_ptr() as *const u8, W * 2) };
        self.buf[a..a + W * 2].copy_from_slice(src);
    }
}

impl OriginDimensions for Frame {
    fn size(&self) -> Size {
        Size::new(W as u32, H as u32)
    }
}

impl DrawTarget for Frame {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(p, c) in pixels {
            if p.x >= 0 && p.y >= 0 && (p.x as usize) < W && (p.y as usize) < H {
                self.put(p.x as usize, p.y as usize, c.into_storage());
            }
        }
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        let area = area.intersection(&self.bounding_box());
        let Some(br) = area.bottom_right() else { return Ok(()) };
        let raw = color.into_storage();
        // Two big-endian pixels per 32-bit word: PSRAM is slow per access, so
        // write words, not bytes (byte-wise clears cost ~10 ms a frame).
        let px = [(raw >> 8) as u8, raw as u8];
        let word = u32::from_ne_bytes([px[0], px[1], px[0], px[1]]);
        let full_rows = area.top_left.x == 0 && br.x as usize == W - 1;
        let mut fill = |a: usize, b: usize| {
            let bytes = &mut self.buf[a..b];
            let (pre, mid, post) = unsafe { bytes.align_to_mut::<u32>() };
            for (i, v) in pre.iter_mut().enumerate() {
                *v = px[i % 2];
            }
            mid.fill(word);
            let off = pre.len() + mid.len() * 4;
            for (i, v) in post.iter_mut().enumerate() {
                *v = px[(off + i) % 2];
            }
        };
        let (x0, x1) = (area.top_left.x as usize, br.x as usize + 1);
        if full_rows {
            fill(area.top_left.y as usize * W * 2, (br.y as usize + 1) * W * 2);
        } else {
            for y in area.top_left.y as usize..=br.y as usize {
                fill((y * W + x0) * 2, (y * W + x1) * 2);
            }
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.fill_solid(&self.bounding_box(), color)
    }
}
