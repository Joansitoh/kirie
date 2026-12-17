//! Drawing guides: a straight ruler and a protractor. Both live in window (client) coordinates,
//! can be dragged around, and make ink strokes that start on their edge follow that edge.

use std::f32::consts::PI;

use kirie_core::raster::{Canvas, Color, Mask, Rect};
use kirie_core::text::{Align, TextRenderer, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::win::{dp, dpf};

fn body_color(pal: &Palette) -> Color {
    if pal.dark {
        Color::argb(0xE6, 0x2B, 0x2B, 0x2B)
    } else {
        Color::argb(0xE6, 0xF7, 0xF7, 0xF7)
    }
}

fn tick_color(pal: &Palette) -> Color {
    pal.text.with_alpha(0xC0)
}

#[derive(Clone, Copy, Debug)]
pub struct Ruler {
    pub cx: f32,
    pub cy: f32,
    /// Radians, clockwise.
    pub angle: f32,
    pub len: f32,
    pub width: f32,
}

impl Ruler {
    pub fn new(cx: f32, cy: f32, dpi: u32) -> Self {
        Ruler { cx, cy, angle: 0.0, len: dpf(760.0, dpi), width: dpf(84.0, dpi) }
    }

    fn axes(&self) -> (f32, f32) {
        (self.angle.cos(), self.angle.sin())
    }

    pub fn to_local(&self, x: f32, y: f32) -> (f32, f32) {
        let (c, s) = self.axes();
        let (dx, dy) = (x - self.cx, y - self.cy);
        (dx * c + dy * s, -dx * s + dy * c)
    }

    pub fn from_local(&self, u: f32, v: f32) -> (f32, f32) {
        let (c, s) = self.axes();
        (self.cx + u * c - v * s, self.cy + u * s + v * c)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let (u, v) = self.to_local(x, y);
        u.abs() <= self.len / 2.0 && v.abs() <= self.width / 2.0
    }

    /// If `(x, y)` is close to one of the long edges, returns that edge's local `v`.
    pub fn edge_near(&self, x: f32, y: f32, tol: f32) -> Option<f32> {
        let (u, v) = self.to_local(x, y);
        if u.abs() > self.len / 2.0 + tol {
            return None;
        }
        [-self.width / 2.0, self.width / 2.0].into_iter().find(|e| (v - e).abs() <= tol)
    }

    /// Projects a point onto the edge `v = edge`.
    pub fn project(&self, x: f32, y: f32, edge: f32, ink_radius: f32) -> (f32, f32) {
        let (u, _) = self.to_local(x, y);
        let off = if edge < 0.0 { -ink_radius } else { ink_radius };
        self.from_local(u.clamp(-self.len / 2.0, self.len / 2.0), edge + off)
    }

    pub fn bounds(&self) -> Rect {
        let r = (self.len.powi(2) + self.width.powi(2)).sqrt() / 2.0 + 4.0;
        Rect::from_ltrb((self.cx - r) as i32, (self.cy - r) as i32, (self.cx + r) as i32 + 1, (self.cy + r) as i32 + 1)
    }

    pub fn rotate_by(&mut self, degrees: f32) {
        let mut d = (self.angle.to_degrees() + degrees).round();
        d = d.rem_euclid(360.0);
        self.angle = d.to_radians();
    }

    pub fn draw(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        let (hl, hw) = (self.len / 2.0, self.width / 2.0);
        let me = *self;
        let mut m = Mask::new(self.bounds());
        m.apply(self.bounds(), |px, py| {
            let (u, v) = me.to_local(px, py);
            let d = (u.abs() - hl).max(v.abs() - hw);
            (0.5 - d).clamp(0.0, 1.0)
        });
        c.blend_mask(&m, body_color(pal));
        // Outline.
        let corners = [self.from_local(-hl, -hw), self.from_local(hl, -hw), self.from_local(hl, hw), self.from_local(-hl, hw)];
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            c.line(a.0, a.1, b.0, b.1, 1.0, pal.control_border);
        }
        // Millimetre ticks on both long edges.
        let mm = dpi as f32 / 25.4;
        let n = (self.len / mm) as i32;
        let tc = tick_color(pal);
        for i in 0..=n {
            let u = -hl + i as f32 * mm;
            let l = if i % 10 == 0 {
                dpf(14.0, dpi)
            } else if i % 5 == 0 {
                dpf(9.0, dpi)
            } else {
                dpf(5.0, dpi)
            };
            for (edge, dir) in [(-hw, 1.0), (hw, -1.0)] {
                let a = self.from_local(u, edge);
                let b = self.from_local(u, edge + dir * l);
                c.line(a.0, a.1, b.0, b.1, 1.0, tc);
            }
        }
        // Angle readout in the middle.
        let deg = (self.angle.to_degrees().round() as i32).rem_euclid(360);
        let label = format!("{deg}°");
        let (w, h) = (dp(56.0, dpi), dp(24.0, dpi));
        let r = Rect::new(self.cx as i32 - w / 2, self.cy as i32 - h / 2, w, h);
        text.draw(c, &label, r, dp(13.0, dpi), SEMIBOLD, pal.text, Align::Center);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Protractor {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
}

impl Protractor {
    pub fn new(cx: f32, cy: f32, dpi: u32) -> Self {
        Protractor { cx, cy, r: dpf(170.0, dpi) }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        ((x - self.cx).powi(2) + (y - self.cy).powi(2)).sqrt() <= self.r
    }

    pub fn edge_near(&self, x: f32, y: f32, tol: f32) -> bool {
        let d = ((x - self.cx).powi(2) + (y - self.cy).powi(2)).sqrt();
        (d - self.r).abs() <= tol
    }

    pub fn project(&self, x: f32, y: f32, ink_radius: f32) -> (f32, f32) {
        let a = (y - self.cy).atan2(x - self.cx);
        let r = self.r + ink_radius;
        (self.cx + r * a.cos(), self.cy + r * a.sin())
    }

    pub fn resize_by(&mut self, delta: f32, dpi: u32) {
        self.r = (self.r + delta).clamp(dpf(80.0, dpi), dpf(600.0, dpi));
    }

    pub fn draw(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        let (cx, cy, r) = (self.cx, self.cy, self.r);
        c.fill_circle(cx, cy, r, body_color(pal));
        c.stroke_circle(cx, cy, r, 1.0, pal.control_border);
        let tc = tick_color(pal);
        for deg in 0..360 {
            let a = deg as f32 * PI / 180.0;
            let l = if deg % 10 == 0 {
                dpf(16.0, dpi)
            } else if deg % 5 == 0 {
                dpf(10.0, dpi)
            } else {
                dpf(5.0, dpi)
            };
            let (ca, sa) = (a.cos(), a.sin());
            c.line(cx + ca * r, cy + sa * r, cx + ca * (r - l), cy + sa * (r - l), 1.0, tc);
        }
        // Centre cross and degree labels every 30°.
        let k = dpf(8.0, dpi);
        c.line(cx - k, cy, cx + k, cy, 1.0, tc);
        c.line(cx, cy - k, cx, cy + k, 1.0, tc);
        let fs = dp(11.0, dpi);
        let lr = r - dpf(30.0, dpi);
        for deg in (0..360).step_by(30) {
            // Mathematical angles: 0° on the right, counter-clockwise.
            let a = -(deg as f32) * PI / 180.0;
            let (x, y) = (cx + a.cos() * lr, cy + a.sin() * lr);
            let rr = Rect::new(x as i32 - dp(18.0, dpi), y as i32 - dp(9.0, dpi), dp(36.0, dpi), dp(18.0, dpi));
            text.draw(c, &format!("{deg}"), rr, fs, SEMIBOLD, pal.text_secondary, Align::Center);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruler_local_roundtrip() {
        let mut r = Ruler::new(100.0, 50.0, 96);
        r.rotate_by(30.0);
        let (u, v) = r.to_local(130.0, 70.0);
        let (x, y) = r.from_local(u, v);
        assert!((x - 130.0).abs() < 1e-3 && (y - 70.0).abs() < 1e-3);
    }

    #[test]
    fn ruler_edge_snap() {
        let r = Ruler::new(0.0, 0.0, 96);
        let e = r.edge_near(10.0, -r.width / 2.0 + 2.0, 6.0);
        assert_eq!(e, Some(-r.width / 2.0));
        let p = r.project(10.0, -r.width / 2.0 + 2.0, -r.width / 2.0, 0.0);
        assert!((p.1 + r.width / 2.0).abs() < 1e-3);
    }

    #[test]
    fn protractor_projects_onto_circle() {
        let p = Protractor { cx: 0.0, cy: 0.0, r: 100.0 };
        let (x, y) = p.project(50.0, 0.0, 0.0);
        assert!((x - 100.0).abs() < 1e-3 && y.abs() < 1e-3);
    }
}
