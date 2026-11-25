//! Small icons drawn with primitives (no icon font), about 18 px, centred on
//! a point. Each sits in a coloured disc in the HA list.

use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Arc, Circle, Line, PrimitiveStyle, Rectangle, Triangle},
};

use crate::{
    model::{Entity, Kind},
    theme::Target,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Bulb,
    Power,
    Play,
    Scene,
    Gauge,
    Compass,
    Bolt,
    Dot,
}

impl Icon {
    pub fn of(e: &Entity) -> Icon {
        if e.is_compass() {
            return Icon::Compass;
        }
        match e.domain() {
            "light" => Icon::Bulb,
            "scene" => Icon::Scene,
            "script" | "button" | "input_button" => Icon::Play,
            "binary_sensor" => Icon::Dot,
            _ if e.kind == Kind::Toggle => Icon::Power,
            _ if e.id.contains("lightning") || e.id.contains("as3935") => Icon::Bolt,
            _ => Icon::Gauge,
        }
    }
}

fn st(c: Rgb565, w: u32) -> PrimitiveStyle<Rgb565> {
    PrimitiveStyle::with_stroke(c, w)
}

fn fill(c: Rgb565) -> PrimitiveStyle<Rgb565> {
    PrimitiveStyle::with_fill(c)
}

/// Draw `icon` centred on (x, y) in colour `c`.
pub fn draw<D: Target>(fb: &mut D, icon: Icon, x: i32, y: i32, c: Rgb565) {
    let p = |dx: i32, dy: i32| Point::new(x + dx, y + dy);
    match icon {
        Icon::Bulb => {
            let _ = Circle::with_center(p(0, -2), 13).into_styled(fill(c)).draw(fb);
            let _ = Rectangle::new(p(-3, 4), Size::new(7, 3)).into_styled(fill(c)).draw(fb);
            let _ = Rectangle::new(p(-2, 8), Size::new(5, 2)).into_styled(fill(c)).draw(fb);
        }
        Icon::Power => {
            // Ring open at the top, bar through the gap.
            let _ = Arc::with_center(p(0, 1), 17, 300.0.deg(), 300.0.deg()).into_styled(st(c, 2)).draw(fb);
            let _ = Line::new(p(0, -8), p(0, 0)).into_styled(st(c, 2)).draw(fb);
        }
        Icon::Play => {
            let _ = Triangle::new(p(-5, -8), p(-5, 8), p(8, 0)).into_styled(fill(c)).draw(fb);
        }
        Icon::Scene => {
            // Four-point sparkle and a small one.
            let _ = Triangle::new(p(-2, -1), p(2, -1), p(0, -9)).into_styled(fill(c)).draw(fb);
            let _ = Triangle::new(p(-2, 1), p(2, 1), p(0, 9)).into_styled(fill(c)).draw(fb);
            let _ = Triangle::new(p(-1, -2), p(-1, 2), p(-9, 0)).into_styled(fill(c)).draw(fb);
            let _ = Triangle::new(p(1, -2), p(1, 2), p(9, 0)).into_styled(fill(c)).draw(fb);
            let _ = Circle::with_center(p(7, -7), 4).into_styled(fill(c)).draw(fb);
        }
        Icon::Gauge => {
            let _ = Arc::with_center(p(0, 2), 18, 150.0.deg(), 240.0.deg()).into_styled(st(c, 2)).draw(fb);
            let _ = Line::new(p(0, 2), p(5, -4)).into_styled(st(c, 2)).draw(fb);
            let _ = Circle::with_center(p(0, 2), 4).into_styled(fill(c)).draw(fb);
        }
        Icon::Compass => {
            let _ = Circle::with_center(p(0, 0), 19).into_styled(st(c, 2)).draw(fb);
            let _ = Triangle::new(p(-3, 0), p(3, 0), p(0, -7)).into_styled(fill(c)).draw(fb);
            let _ = Triangle::new(p(-3, 0), p(3, 0), p(0, 7)).into_styled(st(c, 1)).draw(fb);
        }
        Icon::Bolt => {
            let _ = Triangle::new(p(2, -9), p(-6, 2), p(1, 2)).into_styled(fill(c)).draw(fb);
            let _ = Triangle::new(p(-2, 9), p(6, -2), p(-1, -2)).into_styled(fill(c)).draw(fb);
        }
        Icon::Dot => {
            let _ = Circle::with_center(p(0, 0), 15).into_styled(st(c, 2)).draw(fb);
            let _ = Circle::with_center(p(0, 0), 7).into_styled(fill(c)).draw(fb);
        }
    }
}
