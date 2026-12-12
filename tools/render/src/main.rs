//! Render the dial's screens to PNGs (see README.md).

mod concepts;

use std::{fs, path::Path};

use dial_view::{
    ha_view::{self, Ask, Bat, HaUi, Open, Prompt},
    model::{HaLink, HaState, parse},
    theme::{self, ACCENT, BG, MUTED},
};
use embedded_graphics::{pixelcolor::Rgb565, prelude::*};

const SAMPLE: &str = include_str!("sample_ha.txt");
const D: usize = 360;

/// A plain RGB565 canvas.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Rgb565>,
}

impl dial_view::lvfont::Surface for Canvas {
    fn get(&self, x: i32, y: i32) -> u16 {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return 0;
        }
        embedded_graphics::pixelcolor::raw::RawU16::from(self.px[y as usize * self.w + x as usize]).into_inner()
    }
    fn set(&mut self, x: i32, y: i32, c: u16) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize] = Rgb565::from(embedded_graphics::pixelcolor::raw::RawU16::new(c));
        }
    }
}

impl Canvas {
    fn new(w: usize, h: usize, c: Rgb565) -> Self {
        Self { w, h, px: vec![c; w * h] }
    }
}

impl OriginDimensions for Canvas {
    fn size(&self) -> Size {
        Size::new(self.w as u32, self.h as u32)
    }
}

impl DrawTarget for Canvas {
    type Color = Rgb565;
    type Error = core::convert::Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, pixels: I) -> Result<(), Self::Error> {
        for Pixel(p, c) in pixels {
            if p.x >= 0 && p.y >= 0 && (p.x as usize) < self.w && (p.y as usize) < self.h {
                self.px[p.y as usize * self.w + p.x as usize] = c;
            }
        }
        Ok(())
    }
}

fn rgb(c: Rgb565) -> [u8; 3] {
    [(c.r() << 3) | (c.r() >> 2), (c.g() << 2) | (c.g() >> 4), (c.b() << 3) | (c.b() >> 2)]
}

/// Inside the round glass (with a 1 px soft edge)?
fn inside(x: usize, y: usize) -> bool {
    let (dx, dy) = (x as f32 + 0.5 - 180.0, y as f32 + 0.5 - 180.0);
    dx * dx + dy * dy <= 180.0 * 180.0
}

fn save(c: &Canvas, path: &Path, round: bool) {
    let mut data = Vec::with_capacity(c.w * c.h * 4);
    for y in 0..c.h {
        for x in 0..c.w {
            let [r, g, b] = rgb(c.px[y * c.w + x]);
            let a = if !round || inside(x, y) { 255 } else { 0 };
            data.extend_from_slice(&[r, g, b, a]);
        }
    }
    let f = fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), c.w as u32, c.h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

struct Shot {
    file: &'static str,
    caption: &'static str,
    ui: HaUi,
    /// Change the sample before drawing.
    tweak: fn(&mut HaState),
}

fn screen(h: &HaState, ui: &HaUi) -> Canvas {
    let mut c = Canvas::new(D, D, BG);
    ha_view::draw(&mut c, h, ui);
    ha_view::bottom(&mut c, 5, ACCENT, "Flex slice A", Some(Bat { percent: 82, charging: false }), "192.168.1.50", Some(-63));
    ha_view::menu_cog(&mut c);
    c
}

fn id(s: &str) -> heapless::String<64> {
    heapless::String::try_from(s).unwrap()
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "out".into());
    let out = Path::new(&out);
    fs::create_dir_all(out).unwrap();

    let mut base = HaState::new();
    parse(SAMPLE, &mut base);
    base.link = HaLink::Up;

    let ui = |page, sel| HaUi { page, sel, open: None, prompt: None };
    let none: fn(&mut HaState) = |_| {};
    let shots = [
        Shot { file: "01-shack.png", caption: "Shack list", ui: ui(0, 0), tweak: none },
        Shot { file: "02-shack-scrolled.png", caption: "Shack, knob on Rotator", ui: ui(0, 7), tweak: none },
        Shot {
            file: "03-prompt.png",
            caption: "Tap a switch: asks first",
            ui: HaUi {
                prompt: Some(Prompt {
                    id: id("switch.radio_power"),
                    ask: Ask::Tap,
                    title: "Flex Radio".try_into().unwrap(),
                    question: "turn OFF?".try_into().unwrap(),
                    yes: false,
                }),
                ..ui(0, 5)
            },
            tweak: none,
        },
        Shot {
            file: "04-compass.png",
            caption: "Rotator opened",
            ui: HaUi { open: Some(Open { id: id("input_number.rotator_target"), value: 305, dirty: false }), ..ui(0, 7) },
            tweak: none,
        },
        Shot {
            file: "05-compass-go.png",
            caption: "Knob turned to 245",
            ui: HaUi { open: Some(Open { id: id("input_number.rotator_target"), value: 245, dirty: true }), ..ui(0, 7) },
            tweak: none,
        },
        Shot {
            file: "06-compass-moving.png",
            caption: "Turning: STOP",
            ui: HaUi { open: Some(Open { id: id("input_number.rotator_target"), value: 245, dirty: false }), ..ui(0, 7) },
            tweak: |h| {
                for e in h.entities.iter_mut() {
                    if e.id == "input_number.rotator_target" {
                        e.state = "245".try_into().unwrap();
                    }
                    if e.id == "sensor.rotator_heading" {
                        e.state = "281".try_into().unwrap();
                    }
                }
            },
        },
        Shot { file: "07-lightning.png", caption: "Lightning, all clear", ui: ui(1, 0), tweak: none },
        Shot {
            file: "08-lightning-storm.png",
            caption: "Storm hot, bypass on",
            ui: ui(1, 1),
            tweak: |h| {
                for e in h.entities.iter_mut() {
                    let v = match e.id.as_str() {
                        "switch.antenna" => "off",
                        "binary_sensor.lightning_bypass" => "on",
                        "sensor.lightning_storm_state_om" => "hot",
                        "sensor.as3935_lightning_last_event_distance" => "12",
                        "sensor.lightning_bypass_remaining" => "14",
                        _ => continue,
                    };
                    e.state = v.try_into().unwrap();
                }
            },
        },
        Shot {
            file: "09-ant-prompt.png",
            caption: "Tap ANT: asks first",
            ui: HaUi {
                prompt: Some(Prompt {
                    id: id("script.antenna_toggle"),
                    ask: Ask::Tap,
                    title: "Antenna".try_into().unwrap(),
                    question: "turn OFF?".try_into().unwrap(),
                    yes: true,
                }),
                ..ui(1, 0)
            },
            tweak: none,
        },
        Shot { file: "10-readings.png", caption: "Readings", ui: ui(2, 0), tweak: none },
        Shot { file: "11-lights.png", caption: "Lights", ui: ui(3, 0), tweak: none },
        Shot {
            file: "12-light-dim.png",
            caption: "Light opened: knob dims",
            ui: HaUi { open: Some(Open { id: id("light.bedroom"), value: 65, dirty: false }), ..ui(3, 0) },
            tweak: none,
        },
        Shot { file: "13-home.png", caption: "Home", ui: ui(4, 2), tweak: none },
        Shot {
            file: "14-ha-down.png",
            caption: "No token yet",
            ui: ui(0, 0),
            tweak: |h| {
                h.link = HaLink::Off;
                h.pages.clear();
            },
        },
    ];

    // One PNG per screen, and a contact sheet with captions.
    let cols = 4;
    let (tw, th) = (D + 24, D + 44);
    let rows = shots.len().div_ceil(cols);
    let mut sheet = Canvas::new(cols * tw, rows * th, Rgb565::new(3, 6, 4));
    for (i, s) in shots.iter().enumerate() {
        let mut h = base.clone();
        (s.tweak)(&mut h);
        let c = screen(&h, &s.ui);
        save(&c, &out.join(s.file), true);
        let (ox, oy) = ((i % cols) * tw + 12, (i / cols) * th + 8);
        for y in 0..D {
            for x in 0..D {
                if inside(x, y) {
                    sheet.px[(oy + y) * sheet.w + ox + x] = c.px[y * D + x];
                }
            }
        }
        let mut cap = String::from(s.caption);
        cap.truncate(40);
        theme::text(&mut sheet, &theme::F_MID, &cap, (ox + D / 2) as i32, (oy + D + 26) as i32, MUTED);
        println!("{}", s.file);
    }
    save(&sheet, &out.join("sheet.png"), false);
    println!("sheet.png");

    // TX screen (view/src/tx_view.rs) with sample transmissions.
    {
        use dial_view::tx_view::{self, Lp, Spe, Tx};
        let src = |src: &'static str, avg: f32, peak: f32, swr: f32| Some(Lp { src, avg, peak: peak * 0.8, hold: peak, swr, scale: tx_view::scale_for(peak), alarm: Default::default() });
        let lp = |avg: f32, peak: f32, swr: f32, alarm: &str| Some(Lp { src: "LP-700", avg, peak: peak * 0.8, hold: peak, swr, scale: tx_view::scale_for(peak), alarm: alarm.try_into().unwrap() });
        let spe = |oper: bool, out: f32, temp: i32, warn: &str| Some(Spe { oper, out, temp, level: "H".try_into().unwrap(), warn: warn.try_into().unwrap(), err: false });
        let spe_err = |out: f32, temp: i32, warn: &str| Some(Spe { oper: true, out, temp, level: "H".try_into().unwrap(), warn: warn.try_into().unwrap(), err: true });
        let txs: Vec<(&str, &str, Tx)> = vec![
            ("t1-barefoot.png", "95 W, amp in standby", Tx { lp: lp(95.0, 131.0, 1.06, ""), spe: spe(false, 0.0, 29, ""), band: "20m".try_into().unwrap(), lp_off: false }),
            ("t2-amp.png", "980 W through the SPE", Tx { lp: lp(980.0, 1240.0, 1.32, ""), spe: spe(true, 965.0, 48, ""), band: "40m".try_into().unwrap(), lp_off: false }),
            ("t3-swr.png", "SWR 1.7, amp hot", Tx { lp: lp(610.0, 720.0, 1.7, ""), spe: spe(true, 600.0, 62, ""), band: "15m".try_into().unwrap(), lp_off: false }),
            ("t4-alarm.png", "High SWR alarm", Tx { lp: lp(410.0, 520.0, 2.6, "HIGH SWR"), spe: spe(true, 400.0, 55, ""), band: "10m".try_into().unwrap(), lp_off: false }),
            ("t5-spe-warn.png", "SPE warning (grey)", Tx { lp: lp(560.0, 700.0, 1.2, ""), spe: spe(true, 550.0, 44, "SPE: tune, no power"), band: "17m".try_into().unwrap(), lp_off: false }),
            ("t6-spe-error.png", "SPE error (red)", Tx { lp: lp(300.0, 410.0, 1.4, ""), spe: spe_err(290.0, 51, "SPE: SWR too high"), band: "12m".try_into().unwrap(), lp_off: false }),
            ("t7-spe-meter.png", "No LP-700: power and SWR from the SPE", Tx { lp: src("SPE", 940.0, 1180.0, 1.28), spe: spe(true, 940.0, 47, ""), band: "40m".try_into().unwrap(), lp_off: false }),
            ("t8-radio-meter.png", "No LP-700, amp in standby: the radio's meters", Tx { lp: src("RADIO", 88.0, 102.0, 1.12), spe: spe(false, 0.0, 29, ""), band: "20m".try_into().unwrap(), lp_off: false }),
            ("t9-radio-only.png", "Neither meter: the radio's own", Tx { lp: src("RADIO", 47.0, 58.0, 1.45), spe: None, band: "15m".try_into().unwrap(), lp_off: true }),
            ("t10-no-meter.png", "No meter at all (Flex Controller)", Tx { lp: None, spe: None, band: "20m".try_into().unwrap(), lp_off: false }),
        ];
        let mut sheet = Canvas::new(txs.len() * tw, th, Rgb565::new(3, 6, 4));
        for (i, (file, cap, t)) in txs.iter().enumerate() {
            let mut cv = Canvas::new(D, D, BG);
            tx_view::draw(&mut cv, t);
            ha_view::bottom(&mut cv, 0, ACCENT, "Flex slice A", Some(Bat { percent: 82, charging: false }), "192.168.1.50", Some(-63));
            save(&cv, &out.join(file), true);
            let ox = i * tw + 12;
            for y in 0..D {
                for x in 0..D {
                    if inside(x, y) {
                        sheet.px[(8 + y) * sheet.w + ox + x] = cv.px[y * D + x];
                    }
                }
            }
            theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (8 + D + 26) as i32, MUTED);
        }
        save(&sheet, &out.join("tx.png"), false);
        println!("tx.png");
        // The dial's own push-to-talk (Flex TRX): no meter data.
        let mics = [
            ("m1-talk.png", "Talking: tap STOP (or anywhere) to end", tx_view::MicTx { band: "20m".try_into().unwrap(), mode: "USB".try_into().unwrap(), freq_hz: 14_200_000, rms: -22.0, peak: -9.0, secs: 7, max_secs: 180, sent_pct: Some(99), power: None }),
            ("m3-talk-lp700.png", "Talking, LP-700 answering", tx_view::MicTx { band: "20m".try_into().unwrap(), mode: "USB".try_into().unwrap(), freq_hz: 14_200_000, rms: -20.0, peak: -8.0, secs: 9, max_secs: 180, sent_pct: Some(99), power: Some(tx_view::Lp { src: "LP-700", avg: 38.0, peak: 92.0, hold: 96.0, swr: 1.06, scale: 100.0, alarm: Default::default() }) }),
            ("m4-talk-spe.png", "Talking through the amp, no LP-700", tx_view::MicTx { band: "40m".try_into().unwrap(), mode: "LSB".try_into().unwrap(), freq_hz: 7_150_000, rms: -18.0, peak: -6.0, secs: 14, max_secs: 180, sent_pct: Some(97), power: Some(tx_view::Lp { src: "SPE", avg: 410.0, peak: 880.0, hold: 905.0, swr: 1.32, scale: 1000.0, alarm: Default::default() }) }),
            ("m5-talk-radio.png", "Talking barefoot, the radio's meters", tx_view::MicTx { band: "15m".try_into().unwrap(), mode: "USB".try_into().unwrap(), freq_hz: 21_300_000, rms: -24.0, peak: -11.0, secs: 4, max_secs: 180, sent_pct: Some(100), power: Some(tx_view::Lp { src: "RADIO", avg: 22.0, peak: 71.0, hold: 74.0, swr: 1.62, scale: 100.0, alarm: Default::default() }) }),
            ("m2-loss.png", "Loud, and packets being lost", tx_view::MicTx { band: "40m".try_into().unwrap(), mode: "LSB".try_into().unwrap(), freq_hz: 7_064_000, rms: -8.0, peak: -1.0, secs: 23, max_secs: 180, sent_pct: Some(71), power: None }),
        ];
        let mut sheet = Canvas::new(mics.len() * (D + 24), D + 44, Rgb565::new(3, 6, 4));
        for (i, (file, cap, t)) in mics.iter().enumerate() {
            let mut cv = Canvas::new(D, D, BG);
            tx_view::draw_mic(&mut cv, t);
            ha_view::bottom(&mut cv, 0, ACCENT, "Flex TRX slice A", Some(Bat { percent: 82, charging: false }), "192.168.1.50", Some(if i == 0 { -63 } else { -85 }));
            save(&cv, &out.join(file), true);
            let ox = i * (D + 24) + 12;
            for y in 0..D {
                for x in 0..D {
                    if inside(x, y) {
                        sheet.px[(8 + y) * sheet.w + ox + x] = cv.px[y * D + x];
                    }
                }
            }
            theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (8 + D + 26) as i32, MUTED);
        }
        save(&sheet, &out.join("mic-tx.png"), false);
        println!("mic-tx.png");
    }

    // Flex TRX with the panadapter behind the screen (view/src/flex_view.rs
    // over uber_view's picture), fed as the firmware feeds it.
    {
        use dial_view::flex_view::{self, Top};
        use dial_view::uber_view::{self, Bg, Waterfall, PIC_ROWS, W, WF_ROWS};
        let mut seed = 777u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as f32 / 65535.0
        };
        // (offset Hz, dB over the noise, width Hz)
        let line = |sig: &[(f32, f32, f32)], span: f32, rnd: &mut dyn FnMut() -> f32| -> Vec<f32> {
            (0..360)
                .map(|i| {
                    let hz = (i as f32 + 0.5) / 360.0 * span - span / 2.0;
                    let mut db = -118.0 + rnd() * 6.0;
                    for (off, lvl, bw) in sig {
                        let d = (hz - off) / (bw / 2.0);
                        if d.abs() < 1.0 {
                            db = db.max(-118.0 + lvl * (1.0 - d * d).sqrt() * (0.6 + 0.4 * rnd()));
                        }
                    }
                    db
                })
                .collect()
        };
        let ssb: &[(f32, f32, f32)] = &[(-17_000.0, 22.0, 2700.0), (-6_500.0, 34.0, 2700.0), (1_450.0, 26.0, 2700.0), (9_800.0, 16.0, 2700.0), (18_500.0, 30.0, 2500.0)];
        let cw: &[(f32, f32, f32)] = &[(-15_000.0, 24.0, 300.0), (-9_200.0, 18.0, 300.0), (-3_100.0, 36.0, 300.0), (0.0, 28.0, 300.0), (2_600.0, 20.0, 300.0), (7_700.0, 32.0, 300.0), (13_300.0, 14.0, 300.0), (20_100.0, 25.0, 300.0)];
        // (file, caption, Hz, band, mode, filter, signals, background, page, step note, hint, hint colour)
        let ssb_wide: &[(f32, f32, f32)] = &[(-41_000.0, 20.0, 2700.0), (-29_500.0, 28.0, 2700.0), (-17_000.0, 22.0, 2700.0), (-6_500.0, 34.0, 2700.0), (1_450.0, 26.0, 2700.0), (9_800.0, 16.0, 2700.0), (18_500.0, 30.0, 2500.0), (33_000.0, 24.0, 2700.0), (44_000.0, 18.0, 2700.0)];
        let shots: Vec<(&str, &str, u32, &str, &str, (i32, i32), &[(f32, f32, f32)], Bg, usize, bool, u32)> = vec![
            ("f1-ssb.png", "Flex TRX, USB: tap TALK to transmit", 14_200_000, "20m", "USB", (100, 2800), ssb, Bg::Both, 0, true, 48_000),
            ("f2-cw.png", "Flex TRX, CW (no TALK)", 14_027_000, "20m", "CW", (-250, 250), cw, Bg::Both, 0, false, 48_000),
            ("f3-spec.png", "Dial locked (TALK still works)", 14_200_000, "20m", "USB", (100, 2800), ssb, Bg::Spectrum, 0, true, 48_000),
            ("f4-vol.png", "VOL page", 14_200_000, "20m", "USB", (100, 2800), ssb, Bg::Both, 1, false, 48_000),
            ("f5-zoom.png", "ZOOM page: knob steps the span (96 kHz)", 14_200_000, "20m", "USB", (100, 2800), ssb_wide, Bg::Both, 2, false, 96_000),
        ];
        let mut sheet = Canvas::new(shots.len() * (D + 24), D + 44, Rgb565::new(3, 6, 4));
        for (i, (file, cap, hz, band, mode, filter, sig, bg, page, talk, span)) in shots.iter().enumerate() {
            let mut pics = vec![0u16; W * PIC_ROWS];
            let mut rim = vec![0u32; uber_view::RIM_WORDS];
            let mut wf = Waterfall::new(&mut pics, &mut rim);
            wf.set_bg(*bg);
            for _ in 0..WF_ROWS {
                let l = line(sig, *span as f32, &mut rnd);
                wf.line(&l, *hz, *span);
            }
            let mut cv = Canvas::new(D, D, BG);
            uber_view::picture(&mut cv, &mut wf, true, *hz, filter.0, filter.1);
            flex_view::top_bg(&mut cv, &Top { freq_hz: *hz, disp_x16: *hz as i64 * 16, step_hz: 10, band, mode });
            if *page == 0 {
                flex_view::notes_bg(&mut cv, "step AUTO 10 Hz", *talk, i == 2);
            } else if *page == 2 {
                flex_view::control_plate(&mut cv);
                theme::text(&mut cv, &theme::F_SMALL, "48 kHz", 92, 244, theme::DIM);
                theme::text(&mut cv, &theme::F_SMALL, "192 kHz", 268, 244, theme::DIM);
                theme::text(&mut cv, &theme::F_PAGE, "96 kHz", 180, 246, theme::FG);
            } else {
                flex_view::control_plate(&mut cv);
                theme::rbox(&mut cv, 90, 222, 180, 12, 6, theme::TRACK);
                theme::rbox(&mut cv, 90, 222, 76, 12, 6, ACCENT);
                theme::text(&mut cv, &theme::F_SMALL, "volume 42%", 180, 254, MUTED);
            }
            ha_view::bottom(&mut cv, *page, ACCENT, "Flex TRX slice A", Some(Bat { percent: 82, charging: false }), "192.168.1.50", Some(-63));
            ha_view::menu_cog(&mut cv);
            save(&cv, &out.join(file), true);
            let ox = i * (D + 24) + 12;
            for y in 0..D {
                for x in 0..D {
                    if inside(x, y) {
                        sheet.px[(8 + y) * sheet.w + ox + x] = cv.px[y * D + x];
                    }
                }
            }
            theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (8 + D + 26) as i32, MUTED);
        }
        save(&sheet, &out.join("flex.png"), false);
        println!("flex.png");
        // The plain Flex screen (Controller, or Background: Off).
        let mut cv = Canvas::new(D, D, BG);
        flex_view::top(&mut cv, &Top { freq_hz: 14_200_000, disp_x16: 14_200_000i64 * 16, step_hz: 10, band: "20m", mode: "USB" });
        theme::text(&mut cv, &theme::F_SMALL, "step AUTO 10 Hz", 180, 236, MUTED);
        flex_view::lock_button(&mut cv, false);
        ha_view::bottom_with(&mut cv, 0, false, true, ACCENT, "Flex slice A", Some(Bat { percent: 82, charging: false }), "192.168.1.50", Some(-63));
        ha_view::menu_cog(&mut cv);
        save(&cv, &out.join("flex-controller.png"), true);
    }

    // UberSDR screen (view/src/uber_view.rs), madpsy's Controller layout,
    // with a made-up 40 m band: noise and a few signals.
    {
        use dial_view::uber_view::{self, Bg, Page, UberState, UberUi, Waterfall, PIC_ROWS, W, WF_ROWS};
        let mut seed = 12345u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as f32 / 65535.0
        };
        let (center, span) = (7_124_000u32, 24_000u32);
        let signals = [(-7_800i32, 28.0f32, 900.0f32), (-2_100, 18.0, 2400.0), (0, 22.0, 2600.0), (4_300, 12.0, 300.0), (8_900, 30.0, 2700.0)];
        let mut line = |rnd: &mut dyn FnMut() -> f32| -> Vec<f32> {
            (0..160)
                .map(|i| {
                    let hz = (i as f32 + 0.5) / 160.0 * span as f32 - span as f32 / 2.0;
                    let mut db = -122.0 + rnd() * 7.0;
                    for (off, lvl, bw) in signals {
                        let d = (hz - off as f32) / (bw / 2.0);
                        if d.abs() < 1.0 {
                            db = db.max(-122.0 + lvl * (1.0 - d * d).sqrt() * (0.7 + 0.3 * rnd()));
                        }
                    }
                    db
                })
                .collect()
        };
        let mut pics = vec![0u16; W * PIC_ROWS];
        let mut rim = vec![0u32; uber_view::RIM_WORDS];
        let mut wf = Waterfall::new(&mut pics, &mut rim);
        for _ in 0..WF_ROWS {
            let l = line(&mut rnd);
            wf.line(&l, center, span);
        }
        let mut st = UberState {
            connected: true,
            valid: true,
            usb: true,
            name: "VU2CPL UberSDR".try_into().unwrap(),
            freq: 7_124_000,
            mode: 0,
            snr: Some(15.0),
            audio_up: true,
            volume: 30,
            sql_db: Some(3.0),
            bw_lo: -2700,
            bw_hi: -50,
            step: 500,
            max_hz: 30_000_000,
            ..Default::default()
        };
        let ui = |page, meter| UberUi { page, meter, accel: 1, digit: None, battery: Some((82, false)), readout: 0, rssi: Some(-63) };
        let mut shots: Vec<(&str, &str, UberState, UberUi)> = vec![
            ("u1-tune.png", "TUNE, SNR 15 dB on the rim", st.clone(), ui(Page::Tune, 15.0)),
            ("u2-sql.png", "SQL page, squelch 3 dB open", { let mut s = st.clone(); s.sql_on = true; s.sql_open = true; s }, ui(Page::Sql, 15.0)),
            ("u3-vol.png", "VOL page", st.clone(), ui(Page::Vol, 15.0)),
            ("u4-digit.png", "Digit tuning: 1 kHz digit lit", st.clone(), UberUi { digit: Some(3), ..ui(Page::Tune, 9.0) }),
        ];
        shots.push(("u6-receiver.png", "Receiver mode (dial on Wi-Fi)", { let mut s = st.clone(); s.wifi = true; s.usb = false; s.name = "UberSDR (Wi-Fi)".try_into().unwrap(); s }, ui(Page::Tune, 12.0)));
        shots.push((
            "u7-owrx.png",
            "OWRX Receiver mode (2 m, NFM)",
            {
                let mut s = st.clone();
                s.wifi = true;
                s.usb = false;
                s.name = "VU3ZNG OpenWebRX".try_into().unwrap();
                s.freq = 145_500_000;
                s.mode = 4;
                s.bw_lo = -5000;
                s.bw_hi = 5000;
                s.step = 5000;
                s.min_hz = 144_100_000;
                s.max_hz = 145_900_000;
                s
            },
            ui(Page::Tune, 22.0),
        ));
        st.connected = false;
        st.valid = false;
        shots.push(("u5-waiting.png", "Waiting for the page (USB)", st.clone(), ui(Page::Tune, -5.0)));
        let mut sheet = Canvas::new(cols * tw, 2 * th, Rgb565::new(3, 6, 4));
        for (i, (file, cap, st, u)) in shots.iter().enumerate() {
            // The OpenWebRX shot: a 2 m waterfall under its scale.
            if *file == "u7-owrx.png" {
                for _ in 0..WF_ROWS {
                    let l = line(&mut rnd);
                    wf.line(&l, st.freq, 50_000);
                }
            }
            let mut cv = Canvas::new(D, D, BG);
            uber_view::draw(&mut cv, st, u, Some(&mut wf));
            save(&cv, &out.join(file), true);
            let ox = (i % cols) * tw + 12;
            let oy = (i / cols) * th + 8;
            for y in 0..D {
                for x in 0..D {
                    if inside(x, y) {
                        sheet.px[(oy + y) * sheet.w + ox + x] = cv.px[y * D + x];
                    }
                }
            }
            theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (oy + D + 26) as i32, MUTED);
        }
        save(&sheet, &out.join("uber.png"), false);
        println!("uber.png");

        // The dial redraws only the frequency rows on a knob turn: that must
        // give the same pixels as a full redraw at the new frequency.
        {
            let (_, _, st0, u0) = &shots[3];
            let mut st1 = st0.clone();
            st1.freq += 10; // under a pixel: the marker stays put
            let mut part = Canvas::new(D, D, BG);
            uber_view::draw(&mut part, st0, u0, Some(&mut wf));
            let (y0, y1) = uber_view::FREQ_ROWS;
            uber_view::draw(&mut dial_view::lvfont::Clip { s: &mut part, y0, y1 }, &st1, u0, Some(&mut wf));
            let mut whole = Canvas::new(D, D, BG);
            uber_view::draw(&mut whole, &st1, u0, Some(&mut wf));
            let diff = part.px.iter().zip(&whole.px).filter(|(a, b)| a != b).count();
            println!("band redraw vs full: {diff} pixels differ");
            assert_eq!(diff, 0);
        }

        // His Background and Centre readout settings.
        {
            let (_, _, st0, u0) = &shots[0];
            let mut st = st0.clone();
            st.dbfs = Some(-79.4);
            st.sql_on = true;
            st.sql_open = true;
            let views: [(&str, &str, Bg, u8); 6] = [
                ("b1-both-snr.png", "Both, readout SNR", Bg::Both, 1),
                ("b2-waterfall.png", "Waterfall only", Bg::Waterfall, 0),
                ("b3-spectrum.png", "Spectrum only, readout S-meter", Bg::Spectrum, 3),
                ("b4-off.png", "Background off, readout dBFS", Bg::Off, 2),
                ("b5-wf-smeter.png", "Waterfall, readout S-meter", Bg::Waterfall, 3),
                ("b6-both-off.png", "Both, readout off (now)", Bg::Both, 0),
            ];
            let mut sheet = Canvas::new(cols * tw, 2 * th, Rgb565::new(3, 6, 4));
            for (i, (file, cap, bg, ro)) in views.iter().enumerate() {
                wf.set_bg(*bg);
                wf.set_readout(*ro);
                for _ in 0..PIC_ROWS {
                    let l = line(&mut rnd);
                    wf.line(&l, center, span);
                }
                let u = UberUi { readout: *ro, ..u0.clone() };
                let mut cv = Canvas::new(D, D, BG);
                uber_view::draw(&mut cv, &st, &u, Some(&mut wf));
                save(&cv, &out.join(file), true);
                let (ox, oy) = ((i % cols) * tw + 12, (i / cols) * th + 8);
                for y in 0..D {
                    for x in 0..D {
                        if inside(x, y) {
                            sheet.px[(oy + y) * sheet.w + ox + x] = cv.px[y * D + x];
                        }
                    }
                }
                theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (oy + D + 26) as i32, MUTED);
            }
            save(&sheet, &out.join("backgrounds.png"), false);
            println!("backgrounds.png");
        }
    }

    // madpsy's menu, a sheet and the start-up chooser (view/src/uber_menu.rs).
    {
        use dial_view::uber_menu::{self as m, Choice, Row};
        use dial_view::uber_view::{ACCENT, ACCENT2};
        let rows = [
            Row { icon: "\u{f1eb}", title: "Flex Controller", value: Some("with AetherSDR") },
            Row { icon: "\u{f095}", title: "Flex TRX", value: Some("stand-alone") },
            Row { icon: "\u{f028}", title: "Uber Receiver", value: Some("on Wi-Fi") },
            Row { icon: "\u{f03e}", title: "Background", value: Some("Both") },
            Row { icon: "\u{f0e7}", title: "Background speed", value: Some("Battery\n5/s") },
            Row { icon: "\u{f06e}", title: "Centre readout", value: Some("SNR") },
            Row { icon: "\u{f06e}", title: "Brightness", value: Some("80%") },
            Row { icon: "\u{f0f3}", title: "Haptics", value: Some("On") },
            Row { icon: "\u{f0e7}", title: "LP-700 meter", value: Some("On") },
            Row { icon: "\u{f0e7}", title: "SPE amp", value: Some("Off") },
            Row { icon: "\u{f070}", title: "Screen saver", value: Some("Dim") },
            Row { icon: "\u{f079}", title: "Saver after", value: Some("2 min") },
            Row { icon: "\u{f079}", title: "Off after", value: Some("Auto") },
            Row { icon: "\u{f019}", title: "Sleep after", value: Some("Never") },
            Row { icon: "\u{f021}", title: "Restart", value: Some("choose the mode") },
            Row { icon: "\u{f00d}", title: "Close", value: None },
        ];
        // The grouped menu (2026-12-02).
        let top = [
            Row { icon: "\u{f013}", title: "Radio", value: Some("2.7 kHz  ANT1  100 W") },
            Row { icon: "\u{f079}", title: "Switch mode", value: Some("Flex TRX") },
            Row { icon: "\u{f1eb}", title: "Disconnect", value: Some("free the slice") },
            Row { icon: "\u{f06e}", title: "Display", value: Some("background, brightness") },
            Row { icon: "\u{f070}", title: "Saver and sleep", value: Some("dim, off and sleep") },
            Row { icon: "\u{f1eb}", title: "Network", value: Some("Auto: shack") },
            Row { icon: "\u{f0e7}", title: "TX meters", value: Some("LP-700 and SPE") },
            Row { icon: "\u{f095}", title: "Mic test", value: Some("level and playback") },
            Row { icon: "\u{f019}", title: "Firmware", value: Some("0.2.3") },
            Row { icon: "\u{f021}", title: "Restart", value: Some("choose the mode") },
            Row { icon: "\u{f00d}", title: "Close", value: None },
        ];
        let radio = [
            Row { icon: "\u{f053}", title: "Back", value: None },
            Row { icon: "\u{f028}", title: "Filter width", value: Some("2.7 kHz") },
            Row { icon: "\u{f1eb}", title: "RX antenna", value: Some("ANT1") },
            Row { icon: "\u{f1eb}", title: "TX antenna", value: Some("ANT1") },
            Row { icon: "\u{f028}", title: "AGC", value: Some("Med") },
            Row { icon: "\u{f028}", title: "NR  noise reduction", value: Some("On, 50") },
            Row { icon: "\u{f028}", title: "NB  noise blanker", value: Some("Off") },
            Row { icon: "\u{f028}", title: "ANF  auto notch", value: Some("Off") },
            Row { icon: "\u{f028}", title: "WNB  wideband NB", value: Some("Off") },
            Row { icon: "\u{f0e7}", title: "RF power", value: Some("100 W") },
            Row { icon: "\u{f0e7}", title: "Tune power", value: Some("10 W") },
        ];
        let display = [
            Row { icon: "\u{f053}", title: "Back", value: None },
            Row { icon: "\u{f03e}", title: "Background", value: Some("Both") },
            Row { icon: "\u{f0e7}", title: "Background speed", value: Some("Battery\n5/s") },
            Row { icon: "\u{f06e}", title: "Centre readout", value: Some("SNR") },
            Row { icon: "\u{f06e}", title: "Brightness", value: Some("80%") },
            Row { icon: "\u{f0f3}", title: "Haptics", value: Some("On") },
        ];
        type Draw<'a> = Box<dyn Fn(&mut Canvas) + 'a>;
        let shots: Vec<(&str, &str, Draw)> = vec![
            ("m1-menu.png", "Menu (cog)", Box::new(|f: &mut Canvas| m::roller(f, "C O N T R O L L E R", ACCENT2, &rows, 0, 3, rows.len(), "OPEN"))),
            ("m2-menu-scrolled.png", "Menu, knob turned to the end (Close)", Box::new(|f: &mut Canvas| m::roller(f, "C O N T R O L L E R", ACCENT2, &rows, 0, rows.len() - 1, rows.len(), "CLOSE"))),
            ("m21-lp700.png", "Menu: LP-700 meter row", Box::new(|f: &mut Canvas| m::roller(f, "F L E X   T R X", ACCENT2, &rows, 0, 8, rows.len(), "OPEN"))),
            ("m22-spe.png", "SPE amp sheet", Box::new(|f: &mut Canvas| m::sheet(f, "SPE amp", ACCENT2, &["On", "Off"], Some(1)))),
            ("m3-background.png", "Background sheet", Box::new(|f: &mut Canvas| m::sheet(f, "Background", ACCENT2, &["Off", "Waterfall", "Spectrum", "Both"], Some(3)))),
            ("m4-saver.png", "Screen saver sheet", Box::new(|f: &mut Canvas| m::sheet(f, "Screen saver", ACCENT2, &["Dim", "Screen off", "Dim, then\noff", "Spectrum\noff", "Never"], Some(0)))),
            ("m5-speed.png", "Background speed sheet", Box::new(|f: &mut Canvas| m::sheet(f, "Background speed", ACCENT2, &["Battery\n5/s", "Smooth\n10/s"], Some(0)))),
            ("m7-bright.png", "Brightness sheet", Box::new(|f: &mut Canvas| m::sheet(f, "Brightness", ACCENT2, &["20%", "40%", "60%", "80%", "100%"], Some(3)))),
            ("m8-restart.png", "Restart sheet", Box::new(|f: &mut Canvas| m::sheet(f, "Restart?", ACCENT2, &["Cancel", "Restart", "Wi-Fi\nsetup"], None))),
            ("m50-groups.png", "Menu (cog) in Flex TRX: similar rows grouped, Radio first", Box::new(|f: &mut Canvas| m::roller(f, "F L E X   T R X", ACCENT, &top, 0, 0, top.len(), "OPEN"))),
            ("m51-loop.png", "The knob loops: past Close it comes back to Radio", Box::new(|f: &mut Canvas| m::roller(f, "F L E X   T R X", ACCENT, &top, 0, top.len() - 1, top.len(), "CLOSE"))),
            ("m52-radio.png", "Radio group: the slice's and transmitter's settings", Box::new(|f: &mut Canvas| m::roller(f, "R A D I O", ACCENT, &radio, 0, 1, radio.len(), "ADJUST"))),
            ("m53-radio-dsp.png", "Radio group, further down: noise DSP", Box::new(|f: &mut Canvas| m::roller(f, "R A D I O", ACCENT, &radio, 0, 5, radio.len(), "ADJUST"))),
            ("m54-display.png", "Display group", Box::new(|f: &mut Canvas| m::roller(f, "D I S P L A Y", ACCENT, &display, 0, 1, display.len(), "OPEN"))),
            ("m55-filter.png", "Filter width: the knob widens or narrows (LSB: the edge by the carrier stays)", Box::new(|f: &mut Canvas| m::adjust(f, "Filter width", "2.7 kHz", "-2800 to -100 Hz", 2700.0 / 6000.0, None))),
            ("m56-nr.png", "NR level: turn down past 0 for Off", Box::new(|f: &mut Canvas| m::adjust(f, "NR  noise reduction", "On, 50", "down past 0: Off", 0.5, None))),
            ("m57-rfpower.png", "RF power, with the SPE in Operate", Box::new(|f: &mut Canvas| m::adjust(f, "RF power", "40 W", "0 to 100 W", 0.4, Some("SPE in OPERATE")))),
            ("m58-rxant.png", "RX antenna: the radio's own list", Box::new(|f: &mut Canvas| m::sheet(f, "RX antenna", ACCENT2, &["ANT1", "ANT2", "RX_A", "RX_B", "XVTA", "XVTB"], Some(0)))),
            ("m59-agc.png", "AGC", Box::new(|f: &mut Canvas| m::sheet(f, "AGC", ACCENT2, &["Off", "Slow", "Med", "Fast"], Some(2)))),
            ("m6-start.png", "Start-up: choose the mode", Box::new(|f: &mut Canvas| m::chooser(f, "VU2CPL ESP Dial", &[
                Choice { icon: "\u{f1eb}", title: "CONTROLLER", sub: "Flex", colour: ACCENT },
                Choice { icon: "\u{f095}", title: "TRX", sub: "Flex", colour: ACCENT },
                Choice { icon: "\u{f293}", title: "CONTROLLER", sub: "UberSDR", colour: ACCENT2 },
                Choice { icon: "\u{f028}", title: "RECEIVER", sub: "UberSDR", colour: ACCENT2 },
                Choice { icon: "\u{f028}", title: "RECEIVER", sub: "OWRX", colour: ACCENT2 },
            ], 4))),
            ("m9-receiver-menu.png", "Menu in Receiver mode", Box::new(|f: &mut Canvas| {
                let mut r = rows;
                r[2] = Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") };
                m::roller(f, "R E C E I V E R", ACCENT2, &r, 0, 0, r.len(), "SWITCH")
            })),
            ("m13-receivers.png", "Receivers: closest first (home, then the public list by distance)", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f1eb}", title: "VU2CPL  home", value: Some("192.168.1.10") },
                    Row { icon: "\u{f028}", title: "VU2CPL\tin use", value: Some("23 km  Bangalore, India") },
                    Row { icon: "\u{f028}", title: "VU24DX\t44/50", value: Some("271 km  Kozhikode ,Kerala,India") },
                    Row { icon: "\u{f028}", title: "SV1BTL\t49/50", value: Some("5972 km  Athens, GR") },
                    Row { icon: "\u{f028}", title: "YO3IVV\tfull", value: Some("6034 km  Brebu, Prahova, Romania") },
                ];
                m::roller(f, "R E C E I V E R S   75", ACCENT2, &r, 0, 3, r.len(), "LISTEN")
            })),
            ("m27-receivers-owrx.png", "OWRX Receiver: its own list, OpenWebRX only, by distance from the shack", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f1eb}", title: "VU2CPL  home", value: Some("192.168.1.10") },
                    Row { icon: "\u{f028}", title: "VU2CPL", value: Some("0 km  rx.example.net:8873") },
                    Row { icon: "\u{f028}", title: "VU3ZNG\tin use", value: Some("29 km  rf.siritech.net") },
                    Row { icon: "\u{f028}", title: "VU3ZNG", value: Some("259 km  rx.siritech.net") },
                    Row { icon: "\u{f028}", title: "VU2OHM", value: Some("281 km  136.185.17.232:8073") },
                    Row { icon: "\u{f028}", title: "VU3KNB", value: Some("362 km  vu3knb.co.in") },
                ];
                m::roller(f, "R E C E I V E R S   200", ACCENT2, &r, 0, 3, r.len(), "LISTEN")
            })),
            ("m28-owrx-menu.png", "Menu in OWRX Receiver mode: four switch rows", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f1eb}", title: "Flex Controller", value: Some("with AetherSDR") },
                    Row { icon: "\u{f028}", title: "Choose receiver", value: Some("rf.siritech.net") },
                    Row { icon: "\u{f079}", title: "Band", value: Some("RSP2 VDL2 136-138") },
                    Row { icon: "\u{f095}", title: "Flex TRX", value: Some("stand-alone") },
                    Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") },
                    Row { icon: "\u{f028}", title: "Uber Receiver", value: Some("on Wi-Fi") },
                    Row { icon: "\u{f1eb}", title: "Disconnect", value: Some("free the slot") },
                    rows[3],
                ];
                m::roller(f, "O P E N W E B R X", ACCENT2, &r, 0, 2, r.len(), "OPEN")
            })),
            ("m30-owrx-bands.png", "OWRX bands on the shack's box: free to switch", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f079}", title: "RSP2 2m", value: Some("moves the SDR") },
                    Row { icon: "\u{f079}", title: "RSP2 Airband 118-126", value: Some("moves the SDR") },
                    Row { icon: "\u{f079}", title: "RSP2 Airband 126-134", value: Some("moves the SDR") },
                    Row { icon: "\u{f079}", title: "RSP2 UHF 70cm", value: Some("moves the SDR") },
                    Row { icon: "\u{f079}", title: "RSP2 VDL2 136-138\tin use", value: Some("the band now") },
                    Row { icon: "\u{f079}", title: "RSP2 FM BC", value: Some("moves the SDR") },
                ];
                m::roller(f, "B A N D S", ACCENT2, &r, 0, 1, r.len(), "SWITCH")
            })),
            ("m31-owrx-bands-locked.png", "OWRX bands on a public receiver with others listening: locked", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f079}", title: "RTL-SDR 40m (7 MHz)", value: Some("4 others listening") },
                    Row { icon: "\u{f079}", title: "RTL-SDR 20m (14 MHz)\tin use", value: Some("the band now") },
                    Row { icon: "\u{f079}", title: "RTL-SDR 15m (21 MHz)", value: Some("4 others listening") },
                    Row { icon: "\u{f079}", title: "RTL-SDR 10m (28 MHz)", value: Some("4 others listening") },
                ];
                m::roller(f, "B A N D S", ACCENT2, &r, 0, 1, r.len(), "LOCKED")
            })),
            ("m32-owrx-bands-none.png", "OWRX bands before the receiver has sent any", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f071}", title: "No bands yet", value: Some("not connected to a receiver") },
                ];
                m::roller(f, "B A N D S", ACCENT2, &r, 0, 1, r.len(), "WAIT")
            })),
            ("m29-released-owrx.png", "Disconnected (OWRX Receiver)", Box::new(|f: &mut Canvas| dial_view::uber_view::released(f, "The OpenWebRX slot is free"))),
            ("m14-receivers-loading.png", "Receivers: fetching the list", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f1eb}", title: "VU2CPL  home\tin use", value: Some("192.168.1.10") },
                    Row { icon: "\u{f021}", title: "Public list", value: Some("fetching... 0") },
                ];
                m::roller(f, "R E C E I V E R S", ACCENT2, &r, 0, 1, r.len(), "LISTEN")
            })),
            ("m16-receivers-end.png", "Receivers: the far end of the list", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f028}", title: "IS0-HB3XDC\t25/30", value: Some("7278 km  Sas Tanchittas, Perfug") },
                    Row { icon: "\u{f028}", title: "K3FEF\t140/200", value: Some("13350 km  Milford, PA") },
                    Row { icon: "\u{f028}", title: "K5JBT\t20/20", value: Some("15206 km  Houston, TX") },
                    Row { icon: "\u{f021}", title: "Public list", value: Some("tap to refresh") },
                ];
                m::roller(f, "R E C E I V E R S   75", ACCENT2, &r, 0, 1, r.len(), "LISTEN")
            })),
            ("m15-receiver-menu2.png", "Menu in Receiver mode: the new row", Box::new(|f: &mut Canvas| {
                let r = [
                    rows[0],
                    Row { icon: "\u{f028}", title: "Choose receiver", value: Some("vu2cpl") },
                    rows[1],
                    Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") },
                    rows[3],
                    rows[4],
                ];
                m::roller(f, "R E C E I V E R", ACCENT2, &r, 0, 1, r.len(), "OPEN")
            })),
            ("m11-mic.png", "Mic test, listening", Box::new(|f: &mut Canvas| m::mic_test(f, -38.0, -21.0, m::MicState::Listening, 0.0))),
            ("m12-mic-rec.png", "Mic test, recording", Box::new(|f: &mut Canvas| m::mic_test(f, -30.0, -12.0, m::MicState::Recording, 1.4))),
            ("m60-music-playing.png", "Music player, playing", Box::new(|f: &mut Canvas| {
                m::music(f, &m::MusicView { state: m::MusicState::Playing, track: "Sultans of Swing (Live at Hammersmith)", sub: "3 of 12", pos_ms: 83_000, len_ms: 349_000, volume: 50 })
            })),
            ("m61-music-paused.png", "Music player, paused", Box::new(|f: &mut Canvas| {
                m::music(f, &m::MusicView { state: m::MusicState::Paused, track: "Blue in Green", sub: "7 of 12", pos_ms: 12_000, len_ms: 337_000, volume: 64 })
            })),
            ("m62-music-nocard.png", "Music player, no card", Box::new(|f: &mut Canvas| {
                m::music(f, &m::MusicView { state: m::MusicState::NoCard, track: "", sub: "tap to look again", pos_ms: 0, len_ms: 0, volume: 50 })
            })),
            ("m63-music-list.png", "Music player, the track list", Box::new(|f: &mut Canvas| {
                let names = ["Autumn Leaves", "Blue in Green", "So What", "Sultans of Swing (Live at Hammersmith)", "Take Five", "Time", "Wish You Were Here"];
                let r: Vec<Row> = names.iter().map(|n| Row { icon: "\u{f001}", title: n, value: None }).collect();
                m::roller(f, "T R A C K S   12", ACCENT2, &r, 0, 3, r.len(), "PLAY")
            })),
            ("m64-menu-music.png", "Menu: the Music player row (after Mic test)", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f0e7}", title: "Meters", value: Some("LP-700 and SPE") },
                    Row { icon: "\u{f095}", title: "Mic test", value: Some("level and playback") },
                    Row { icon: "\u{f001}", title: "Music player", value: Some("playing: Take Five") },
                    Row { icon: "\u{f019}", title: "Firmware", value: Some("0.2.6") },
                    Row { icon: "\u{f021}", title: "Restart", value: Some("choose the mode") },
                ];
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 2, r.len(), "OPEN")
            })),
            ("m10-flex-menu.png", "Menu on the Flex screen", Box::new(|f: &mut Canvas| {
                let mut r = rows;
                r[0] = Row { icon: "\u{f095}", title: "Flex TRX", value: Some("stand-alone") };
                r[1] = Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") };
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 0, r.len(), "SWITCH")
            })),
            ("m17-flex-menu-vpn.png", "Menu on the Flex screen: the VPN switch", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f095}", title: "Flex TRX", value: Some("stand-alone") },
                    Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") },
                    rows[2],
                    Row { icon: "\u{f1eb}", title: "VPN tunnel", value: Some("Auto") },
                    rows[3],
                    rows[4],
                ];
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 3, r.len(), "OPEN")
            })),
            ("m23-receiver-disconnect.png", "Menu in Receiver mode: Disconnect", Box::new(|f: &mut Canvas| {
                let r = [
                    rows[0],
                    Row { icon: "\u{f028}", title: "Choose receiver", value: Some("vu2cpl") },
                    rows[1],
                    Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") },
                    Row { icon: "\u{f1eb}", title: "Disconnect", value: Some("free the slot") },
                    rows[3],
                ];
                m::roller(f, "R E C E I V E R", ACCENT2, &r, 0, 4, r.len(), "FREE")
            })),
            ("m24-flex-disconnect.png", "Menu on Flex TRX: Disconnect (after the VPN row)", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f095}", title: "Flex Controller", value: Some("with AetherSDR") },
                    Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") },
                    rows[2],
                    Row { icon: "\u{f1eb}", title: "VPN tunnel", value: Some("Auto") },
                    Row { icon: "\u{f1eb}", title: "Disconnect", value: Some("free the slice") },
                    rows[3],
                ];
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 4, r.len(), "FREE")
            })),
            ("m25-released-receiver.png", "Disconnected (Receiver mode)", Box::new(|f: &mut Canvas| dial_view::uber_view::released(f, "The UberSDR slot is free"))),
            ("m26-released-flex.png", "Disconnected (Flex TRX)", Box::new(|f: &mut Canvas| dial_view::uber_view::released(f, "The Flex slice is free"))),
            ("m18-vpn-sheet.png", "VPN tunnel sheet", Box::new(|f: &mut Canvas| m::sheet(f, "VPN tunnel", ACCENT2, &["Off", "Auto", "Always"], Some(1)))),
            ("m19-menu-wifi.png", "Menu: the Wi-Fi row (before Restart)", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f019}", title: "Sleep after", value: Some("Never") },
                    Row { icon: "\u{f095}", title: "Mic test", value: Some("level and playback") },
                    Row { icon: "\u{f1eb}", title: "Wi-Fi", value: Some("Auto: <home-wifi>") },
                    Row { icon: "\u{f021}", title: "Restart", value: Some("choose the mode") },
                    Row { icon: "\u{f00d}", title: "Close", value: None },
                ];
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 2, r.len(), "OPEN")
            })),
            ("m40-menu-firmware.png", "Menu: the Firmware row (after Wi-Fi), an update found", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f095}", title: "Mic test", value: Some("level and playback") },
                    Row { icon: "\u{f1eb}", title: "Wi-Fi", value: Some("Auto: <home-wifi>") },
                    Row { icon: "\u{f019}", title: "Firmware", value: Some("0.2.1 available") },
                    Row { icon: "\u{f021}", title: "Restart", value: Some("choose the mode") },
                    Row { icon: "\u{f00d}", title: "Close", value: None },
                ];
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 2, r.len(), "OPEN")
            })),
            ("m41-menu-firmware-progress.png", "Menu: the Firmware row while downloading", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f095}", title: "Mic test", value: Some("level and playback") },
                    Row { icon: "\u{f1eb}", title: "Wi-Fi", value: Some("Auto: <home-wifi>") },
                    Row { icon: "\u{f019}", title: "Firmware", value: Some("downloading 37%") },
                    Row { icon: "\u{f021}", title: "Restart", value: Some("choose the mode") },
                    Row { icon: "\u{f00d}", title: "Close", value: None },
                ];
                m::roller(f, "S E T T I N G S", ACCENT, &r, 0, 2, r.len(), "OPEN")
            })),
            ("m42-firmware-checking.png", "Firmware sheet: opening it checks at once", Box::new(|f: &mut Canvas| m::sheet(f, "Checking...", ACCENT2, &["Close"], None))),
            ("m43-firmware-install.png", "Firmware sheet: an update found, straight to Install", Box::new(|f: &mut Canvas| m::sheet(f, "Install 0.2.2?", ACCENT2, &["Cancel", "Install"], None))),
            ("m44-firmware-latest.png", "Firmware sheet: already the latest", Box::new(|f: &mut Canvas| m::sheet(f, "0.2.2 is the latest", ACCENT2, &["Close"], None))),
            ("m45-firmware-downloading.png", "Firmware sheet: after Install, the progress in the same sheet", Box::new(|f: &mut Canvas| m::sheet(f, "Downloading 37%", ACCENT2, &["Close"], None))),
            ("m46-firmware-failed.png", "Firmware sheet: the check failed or nothing online", Box::new(|f: &mut Canvas| m::sheet(f, "None online", ACCENT2, &["Close", "Try\nagain"], None))),
            ("m33-flex-menu-smartlink.png", "Menu on the Flex screen: SmartLink and SmartLink radio rows (after VPN)", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f293}", title: "Uber Controller", value: Some("web page") },
                    rows[2],
                    Row { icon: "\u{f1eb}", title: "VPN tunnel", value: Some("Auto") },
                    Row { icon: "\u{f1eb}", title: "SmartLink", value: Some("Always") },
                    Row { icon: "\u{f095}", title: "SmartLink radio", value: Some("6600") },
                    Row { icon: "\u{f1eb}", title: "Disconnect", value: Some("free the slice") },
                    rows[3],
                ];
                m::roller(f, "F L E X   T R X", ACCENT2, &r, 0, 4, r.len(), "OPEN")
            })),
            ("m34-smartlink-sheet.png", "SmartLink sheet", Box::new(|f: &mut Canvas| m::sheet(f, "SmartLink", ACCENT2, &["Off", "Auto", "Always"], Some(2)))),
            ("m35-smartlink-radios.png", "SmartLink radio list: the account's radios", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f095}", title: "6600\tin use", value: Some("FLEX-6600, connected") },
                    Row { icon: "\u{f095}", title: "6600M", value: Some("FLEX-6600M") },
                    Row { icon: "\u{f095}", title: "6400", value: Some("FLEX-6400, In_Use") },
                ];
                m::roller(f, "S M A R T L I N K", ACCENT, &r, 0, 2, r.len(), "USE")
            })),
            ("m36-smartlink-asking.png", "SmartLink radio list while signing in", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f071}", title: "Asking SmartLink", value: Some("signing in") },
                ];
                m::roller(f, "S M A R T L I N K", ACCENT, &r, 0, 1, r.len(), "WAIT")
            })),
            ("m37-smartlink-failed.png", "SmartLink radio list when the sign-in failed", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f071}", title: "No list", value: Some("no DNS") },
                ];
                m::roller(f, "S M A R T L I N K", ACCENT, &r, 0, 1, r.len(), "RETRY")
            })),
            ("m20-wifi-list.png", "Wi-Fi list: tap one to join it", Box::new(|f: &mut Canvas| {
                let r = [
                    Row { icon: "\u{f053}", title: "Back", value: None },
                    Row { icon: "\u{f1eb}", title: "Auto\tin use", value: Some("strongest heard") },
                    Row { icon: "\u{f1eb}", title: "<home-wifi>", value: Some("on, -66 dBm") },
                    Row { icon: "\u{f1eb}", title: "Phone hotspot", value: Some("-48 dBm") },
                    Row { icon: "\u{f1eb}", title: "MacBook", value: Some("not heard") },
                ];
                m::roller(f, "W I - F I", ACCENT, &r, 0, 2, r.len(), "JOIN")
            })),
        ];
        let mut sheet = Canvas::new(cols * tw, shots.len().div_ceil(cols) * th, Rgb565::new(3, 6, 4));
        for (i, (file, cap, draw)) in shots.iter().enumerate() {
            let mut cv = Canvas::new(D, D, BG);
            draw(&mut cv);
            save(&cv, &out.join(file), true);
            let (ox, oy) = ((i % cols) * tw + 12, (i / cols) * th + 8);
            for y in 0..D {
                for x in 0..D {
                    if inside(x, y) {
                        sheet.px[(oy + y) * sheet.w + ox + x] = cv.px[y * D + x];
                    }
                }
            }
            theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (oy + D + 26) as i32, MUTED);
        }
        save(&sheet, &out.join("menu.png"), false);
        println!("menu.png");
    }

    // Second-round concepts (UberSDR-dial style).
    use concepts as c;
    type Draw = Box<dyn Fn(&mut Canvas)>;
    let b = base.clone();
    let p1 = b.clone();
    let p2 = b.clone();
    let tx = |t: c::Tx<'static>| -> Draw {
        Box::new(move |f: &mut Canvas| {
            c::clear(f);
            c::tx(f, &t);
            c::page_bar(f, 0);
        })
    };
    let ideas: Vec<(&str, &str, Draw)> = vec![
        ("c4-pills-shack.png", "2 Pills: Shack", Box::new(move |f| { c::clear(f); c::ha_pills(f, &p1, 0, 0); c::page_bar(f, 4); })),
        ("c5-pills-lights.png", "2 Pills: Lights", Box::new(move |f| { c::clear(f); c::ha_pills(f, &p2, 3, 0); c::page_bar(f, 4); })),
        ("c6-tx-barefoot.png", "TX: 95 W, amp standby", tx(c::Tx { avg: 95.0, peak: 131.0, range: 200.0, swr: 1.06, band: "20m", spe_oper: false, spe_out: 0.0, spe_swr: 1.0, spe_temp: 31, alarm: None })),
        ("c7-tx-amp.png", "TX: 980 W through the SPE", tx(c::Tx { avg: 980.0, peak: 1240.0, range: 2000.0, swr: 1.32, band: "40m", spe_oper: true, spe_out: 965.0, spe_swr: 1.3, spe_temp: 48, alarm: None })),
        ("c8-tx-alarm.png", "TX: high SWR alarm", tx(c::Tx { avg: 410.0, peak: 520.0, range: 2000.0, swr: 2.6, band: "15m", spe_oper: true, spe_out: 400.0, spe_swr: 2.6, spe_temp: 55, alarm: Some("HIGH SWR") })),
    ];
    let rows = ideas.len().div_ceil(cols);
    let mut sheet = Canvas::new(cols * tw, rows * th, Rgb565::new(3, 6, 4));
    for (i, (file, cap, draw)) in ideas.iter().enumerate() {
        let mut cv = Canvas::new(D, D, BG);
        draw(&mut cv);
        save(&cv, &out.join(file), true);
        let (ox, oy) = ((i % cols) * tw + 12, (i / cols) * th + 8);
        for y in 0..D {
            for x in 0..D {
                if inside(x, y) {
                    sheet.px[(oy + y) * sheet.w + ox + x] = cv.px[y * D + x];
                }
            }
        }
        theme::text(&mut sheet, &theme::F_MID, cap, (ox + D / 2) as i32, (oy + D + 26) as i32, MUTED);
    }
    save(&sheet, &out.join("concepts.png"), false);
    println!("concepts.png");
}
