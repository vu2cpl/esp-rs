//! Render the dial's screens to PNGs (see README.md).

mod concepts;

use std::{fs, path::Path};

use dial_view::{
    ha_view::{self, Ask, Bat, HaUi, Open, Prompt},
    model::{HaLink, HaState, parse},
    theme::{self, ACCENT, BG, MUTED},
};
use embedded_graphics::{pixelcolor::Rgb565, prelude::*};

const SAMPLE: &str = include_str!("sample.txt");
const D: usize = 360;

/// A plain RGB565 canvas.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Rgb565>,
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
    ha_view::bottom(&mut c, 4, ACCENT, "Flex slice A", Some(Bat { percent: 82, charging: false }), "<dial-ip>");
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
        let lp = |avg: f32, peak: f32, swr: f32, alarm: &str| Some(Lp { avg, peak, swr, scale: tx_view::scale_for(peak), alarm: alarm.try_into().unwrap() });
        let spe = |oper: bool, out: f32, temp: i32, warn: &str| Some(Spe { oper, out, temp, level: "H".try_into().unwrap(), warn: warn.try_into().unwrap() });
        let txs: Vec<(&str, &str, Tx)> = vec![
            ("t1-barefoot.png", "95 W, amp in standby", Tx { lp: lp(95.0, 131.0, 1.06, ""), spe: spe(false, 0.0, 29, ""), band: "20m".try_into().unwrap() }),
            ("t2-amp.png", "980 W through the SPE", Tx { lp: lp(980.0, 1240.0, 1.32, ""), spe: spe(true, 965.0, 48, ""), band: "40m".try_into().unwrap() }),
            ("t3-swr.png", "SWR 1.7, amp hot", Tx { lp: lp(610.0, 720.0, 1.7, ""), spe: spe(true, 600.0, 62, ""), band: "15m".try_into().unwrap() }),
            ("t4-alarm.png", "High SWR alarm", Tx { lp: lp(410.0, 520.0, 2.6, "HIGH SWR"), spe: spe(true, 400.0, 55, ""), band: "10m".try_into().unwrap() }),
        ];
        let mut sheet = Canvas::new(cols * tw, th, Rgb565::new(3, 6, 4));
        for (i, (file, cap, t)) in txs.iter().enumerate() {
            let mut cv = Canvas::new(D, D, BG);
            tx_view::draw(&mut cv, t);
            ha_view::bottom(&mut cv, 0, ACCENT, "Flex slice A", Some(Bat { percent: 82, charging: false }), "<dial-ip>");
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
