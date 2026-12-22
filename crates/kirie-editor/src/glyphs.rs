//! Toolbar glyphs for the shape and text tools, drawn with the same 16×16 grid and stroke weight
//! as `kirie_core::icons`.

use std::f32::consts::PI;

use kirie_core::raster::{Canvas, Color, Mask, Rect};

use crate::doc::ShapeKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Shapes,
    Shape(ShapeKind),
    TextActions,
    CopyText,
    Redact,
    /// Capital T (text tool).
    Text,
    /// A box behind a T (text background).
    TextBox,
    /// A circled 1 (numbered steps).
    Step,
    /// Chequered square (pixelate).
    Mosaic,
    /// Eyedropper (pick a colour from the image).
    Dropper,
    /// Still camera (snip half of the capture switch).
    Camera,
    /// Video camera (recording half of the capture switch).
    Video,
    /// Stopwatch (a snip delay is set).
    Timer,
    /// Crossed-out stopwatch (no delay).
    TimerOff,
    /// The four-square Windows key, filled.
    WinKey,
}

struct Pen<'a> {
    m: &'a mut Mask,
    ox: f32,
    oy: f32,
    s: f32,
    r: f32,
}

impl Pen<'_> {
    fn p(&self, x: f32, y: f32) -> (f32, f32) {
        (self.ox + x * self.s, self.oy + y * self.s)
    }

    fn l(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let (a, b) = (self.p(x0, y0), self.p(x1, y1));
        self.m.capsule(a.0, a.1, b.0, b.1, self.r);
    }

    fn poly(&mut self, pts: &[(f32, f32)], closed: bool) {
        let v: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.m.polyline(&v, self.r, closed);
    }

    fn rr(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32) {
        let (a, s) = (self.p(x, y), self.s);
        self.m.ring_round_rect(a.0, a.1, w * s, h * s, rad * s, self.r * 2.0);
    }

    fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32) {
        let (a, s) = (self.p(x, y), self.s);
        self.m.fill_round_rect(a.0, a.1, w * s, h * s, rad * s);
    }

    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) {
        let pts: Vec<(f32, f32)> = (0..48)
            .map(|i| {
                let t = i as f32 / 48.0 * 2.0 * PI;
                (cx + rx * t.cos(), cy + ry * t.sin())
            })
            .collect();
        self.poly(&pts, true);
    }
}

fn shape(g: Glyph, p: &mut Pen) {
    match g {
        Glyph::Shape(ShapeKind::Line) => p.l(2.5, 13.5, 13.5, 2.5),
        Glyph::Shape(ShapeKind::Arrow) => {
            p.l(13.5, 13.5, 3.0, 3.0);
            p.poly(&[(2.5, 8.5), (2.5, 2.5), (8.5, 2.5)], false);
        }
        Glyph::Shape(ShapeKind::Rect) => p.rr(2.5, 2.5, 11.0, 11.0, 1.0),
        Glyph::Shape(ShapeKind::Ellipse) => p.ellipse(8.0, 8.0, 5.8, 5.8),
        Glyph::Shapes => {
            // Overlapping circle and rounded square.
            p.ellipse(6.0, 6.0, 4.3, 4.3);
            p.rr(6.5, 6.5, 8.0, 8.0, 1.8);
        }
        Glyph::TextActions => {
            // Scan corners around three lines of text.
            p.poly(&[(1.5, 4.5), (1.5, 1.5), (4.5, 1.5)], false);
            p.poly(&[(11.5, 1.5), (14.5, 1.5), (14.5, 4.5)], false);
            p.poly(&[(14.5, 11.5), (14.5, 14.5), (11.5, 14.5)], false);
            p.poly(&[(4.5, 14.5), (1.5, 14.5), (1.5, 11.5)], false);
            p.l(4.5, 5.5, 11.5, 5.5);
            p.l(4.5, 8.0, 11.5, 8.0);
            p.l(4.5, 10.5, 9.0, 10.5);
        }
        Glyph::CopyText => {
            p.rr(5.5, 5.0, 8.5, 9.5, 1.5);
            p.poly(&[(3.0, 11.0), (3.0, 3.8), (4.3, 2.5), (10.0, 2.5)], false);
            p.l(7.5, 8.0, 12.0, 8.0);
            p.l(7.5, 10.5, 10.5, 10.5);
        }
        Glyph::Redact => {
            p.rr(1.5, 2.5, 13.0, 11.0, 1.8);
            p.fill(4.0, 5.0, 8.0, 2.5, 0.6);
            p.fill(4.0, 9.0, 5.5, 2.5, 0.6);
        }
        Glyph::Text => {
            p.poly(&[(2.8, 5.0), (2.8, 2.8), (13.2, 2.8), (13.2, 5.0)], false);
            p.l(8.0, 2.8, 8.0, 13.2);
            p.l(6.0, 13.2, 10.0, 13.2);
        }
        Glyph::TextBox => {
            p.rr(1.5, 1.5, 13.0, 13.0, 2.2);
            p.l(5.0, 5.0, 11.0, 5.0);
            p.l(8.0, 5.0, 8.0, 11.5);
        }
        Glyph::Step => {
            p.ellipse(8.0, 8.0, 6.3, 6.3);
            p.poly(&[(6.4, 6.4), (8.3, 4.9), (8.3, 11.2)], false);
        }
        Glyph::Mosaic => {
            p.rr(1.75, 1.75, 12.5, 12.5, 1.5);
            for (x, y) in [(4.0, 4.0), (9.3, 4.0), (6.65, 6.65), (4.0, 9.3), (9.3, 9.3)] {
                p.fill(x, y, 2.65, 2.65, 0.2);
            }
        }
        Glyph::Dropper => {
            p.poly(&[(8.2, 5.0), (3.0, 10.2), (2.2, 13.8), (5.8, 13.0), (11.0, 7.8)], false);
            p.l(7.0, 3.8, 12.2, 9.0);
            p.poly(&[(9.6, 6.4), (12.6, 3.4)], false);
            p.fill(11.0, 2.0, 3.2, 3.2, 1.4);
        }
        Glyph::Camera => {
            p.rr(1.5, 4.0, 13.0, 9.5, 2.0);
            p.poly(&[(5.5, 4.0), (6.5, 2.5), (9.5, 2.5), (10.5, 4.0)], false);
            p.ellipse(8.0, 8.75, 2.5, 2.5);
        }
        Glyph::Video => {
            p.rr(1.0, 3.75, 10.0, 8.5, 2.0);
            p.poly(&[(11.0, 7.0), (15.0, 5.0), (15.0, 11.0), (11.0, 9.0)], false);
        }
        Glyph::Timer | Glyph::TimerOff => {
            p.ellipse(8.0, 9.0, 5.5, 5.5);
            p.l(6.5, 1.5, 9.5, 1.5);
            p.l(8.0, 9.0, 8.0, 6.0);
            if g == Glyph::TimerOff {
                p.l(2.0, 2.5, 14.0, 14.5);
            }
        }
        Glyph::WinKey => {
            p.fill(1.5, 1.5, 6.0, 6.0, 0.6);
            p.fill(8.5, 1.5, 6.0, 6.0, 0.6);
            p.fill(1.5, 8.5, 6.0, 6.0, 0.6);
            p.fill(8.5, 8.5, 6.0, 6.0, 0.6);
        }
    }
}

/// Draws a glyph centred in `r`, `size` pixels square.
pub fn draw_centered(c: &mut Canvas, g: Glyph, r: Rect, size: f32, color: Color) {
    let x = (r.x as f32 + (r.w as f32 - size) / 2.0).round();
    let y = (r.y as f32 + (r.h as f32 - size) / 2.0).round();
    let rect = Rect::new(x.floor() as i32 - 1, y.floor() as i32 - 1, size.ceil() as i32 + 3, size.ceil() as i32 + 3);
    let mut m = Mask::new(rect);
    let s = size / 16.0;
    let rad = (s * 0.55).max(0.5);
    let mut pen = Pen { m: &mut m, ox: x, oy: y, s, r: rad };
    shape(g, &mut pen);
    c.blend_mask(&m, color);
}
