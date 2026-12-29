//! Kirie's own line-icon set, described as vector strokes on a 16×16 grid and rasterized at any
//! size. No bitmap assets are shipped.

use std::f32::consts::{FRAC_PI_2, PI};

use crate::image::Image;
use crate::raster::{Canvas, Color, Mask, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    SnipRect,
    SnipWindow,
    SnipElement,
    SnipFull,
    SnipFreeform,
    Clock,
    Close,
    Plus,
    Pen,
    Highlighter,
    Eraser,
    Ruler,
    Protractor,
    Crop,
    Undo,
    Redo,
    ZoomIn,
    ZoomOut,
    Save,
    Copy,
    Share,
    More,
    Settings,
    Minimize,
    Maximize,
    Restore,
    ChevronDown,
    Check,
    Folder,
    Print,
    OpenWith,
    Picture,
    Scissors,
    Trash,
    Pin,
    Aspect,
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

    fn circle(&mut self, cx: f32, cy: f32, rad: f32) {
        let a = self.p(cx, cy);
        self.m.ring(a.0, a.1, rad * self.s, self.r * 2.0);
    }

    fn dot(&mut self, cx: f32, cy: f32, rad: f32) {
        let a = self.p(cx, cy);
        self.m.disc(a.0, a.1, rad * self.s);
    }

    fn arc(&mut self, cx: f32, cy: f32, rad: f32, a0: f32, a1: f32) {
        let a = self.p(cx, cy);
        self.m.arc(a.0, a.1, rad * self.s, a0, a1, self.r * 2.0);
    }
}

fn shape(icon: Icon, p: &mut Pen) {
    match icon {
        Icon::SnipRect => {
            // Rectangle whose bottom-right corner opens onto a small "+".
            p.poly(
                &[(9.5, 12.5), (3.0, 12.5), (1.5, 11.0), (1.5, 4.0), (3.0, 2.5), (12.0, 2.5), (13.5, 4.0), (13.5, 9.0)],
                false,
            );
            p.l(13.0, 10.5, 13.0, 15.0);
            p.l(10.75, 12.75, 15.25, 12.75);
        }
        Icon::SnipWindow => {
            p.rr(1.5, 2.5, 13.0, 11.0, 1.8);
            p.l(1.5, 5.5, 14.5, 5.5);
        }
        Icon::SnipElement => {
            // Window split into a side bar and two panels.
            p.rr(1.5, 2.5, 13.0, 11.0, 1.8);
            p.l(6.0, 2.5, 6.0, 13.5);
            p.l(6.0, 8.0, 14.5, 8.0);
        }
        Icon::SnipFull => {
            p.poly(&[(1.5, 5.0), (1.5, 2.5), (4.5, 2.5)], false);
            p.poly(&[(11.5, 2.5), (14.5, 2.5), (14.5, 5.0)], false);
            p.poly(&[(14.5, 11.0), (14.5, 13.5), (11.5, 13.5)], false);
            p.poly(&[(4.5, 13.5), (1.5, 13.5), (1.5, 11.0)], false);
            p.rr(4.5, 5.0, 7.0, 6.0, 1.0);
        }
        Icon::SnipFreeform => {
            p.poly(
                &[
                    (3.0, 6.0),
                    (5.5, 3.0),
                    (9.0, 3.5),
                    (12.5, 2.5),
                    (14.0, 6.0),
                    (12.0, 9.0),
                    (13.0, 12.5),
                    (9.0, 13.5),
                    (6.0, 11.5),
                    (2.5, 12.0),
                    (2.0, 9.0),
                ],
                true,
            );
        }
        Icon::Clock => {
            p.circle(8.0, 8.0, 6.0);
            p.poly(&[(8.0, 4.5), (8.0, 8.0), (10.5, 9.5)], false);
        }
        Icon::Close => {
            p.l(3.5, 3.5, 12.5, 12.5);
            p.l(12.5, 3.5, 3.5, 12.5);
        }
        Icon::Plus => {
            p.l(8.0, 2.5, 8.0, 13.5);
            p.l(2.5, 8.0, 13.5, 8.0);
        }
        Icon::Pen => {
            p.poly(&[(2.5, 13.5), (3.3, 10.2), (10.8, 2.7), (13.3, 5.2), (5.8, 12.7)], true);
            p.l(9.3, 4.2, 11.8, 6.7);
        }
        Icon::Highlighter => {
            p.poly(&[(4.0, 10.0), (10.5, 3.5), (13.0, 6.0), (6.5, 12.5)], true);
            p.poly(&[(4.0, 10.0), (3.0, 13.0), (6.5, 12.5)], false);
            p.l(1.5, 14.5, 9.0, 14.5);
        }
        Icon::Eraser => {
            p.poly(&[(6.5, 13.5), (2.5, 9.5), (9.5, 2.5), (14.0, 7.0), (7.5, 13.5)], true);
            p.l(5.0, 7.0, 10.5, 12.5);
            p.l(7.5, 13.5, 14.0, 13.5);
        }
        Icon::Ruler => {
            p.poly(&[(1.5, 11.0), (11.0, 1.5), (14.5, 5.0), (5.0, 14.5)], true);
            p.l(4.5, 8.0, 6.0, 9.5);
            p.l(6.5, 6.0, 8.5, 8.0);
            p.l(8.5, 4.0, 10.0, 5.5);
        }
        Icon::Protractor => {
            p.arc(8.0, 12.0, 6.5, PI, 2.0 * PI);
            p.l(1.5, 12.0, 14.5, 12.0);
            p.arc(8.0, 12.0, 2.5, PI, 2.0 * PI);
            p.l(8.0, 5.5, 8.0, 7.0);
        }
        Icon::Crop => {
            p.poly(&[(4.5, 1.5), (4.5, 11.5), (14.5, 11.5)], false);
            p.poly(&[(1.5, 4.5), (11.5, 4.5), (11.5, 14.5)], false);
        }
        Icon::Undo => {
            p.poly(&[(5.5, 3.0), (2.5, 6.0), (5.5, 9.0)], false);
            p.l(2.5, 6.0, 10.0, 6.0);
            p.arc(10.0, 9.5, 3.5, -FRAC_PI_2, FRAC_PI_2);
            p.l(10.0, 13.0, 6.0, 13.0);
        }
        Icon::Redo => {
            p.poly(&[(10.5, 3.0), (13.5, 6.0), (10.5, 9.0)], false);
            p.l(13.5, 6.0, 6.0, 6.0);
            p.arc(6.0, 9.5, 3.5, 3.0 * FRAC_PI_2, FRAC_PI_2);
            p.l(6.0, 13.0, 10.0, 13.0);
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            p.circle(7.0, 7.0, 5.0);
            p.l(10.7, 10.7, 14.0, 14.0);
            p.l(4.8, 7.0, 9.2, 7.0);
            if icon == Icon::ZoomIn {
                p.l(7.0, 4.8, 7.0, 9.2);
            }
        }
        Icon::Save => {
            p.poly(&[(2.5, 2.5), (11.5, 2.5), (13.5, 4.5), (13.5, 13.5), (2.5, 13.5)], true);
            p.poly(&[(5.0, 2.5), (5.0, 5.5), (10.5, 5.5), (10.5, 2.5)], false);
            p.rr(5.0, 9.0, 6.0, 4.5, 0.8);
        }
        Icon::Copy => {
            p.rr(5.5, 5.0, 8.5, 9.5, 1.5);
            p.poly(&[(3.0, 11.0), (3.0, 3.8), (4.3, 2.5), (10.0, 2.5)], false);
        }
        Icon::Share => {
            p.poly(&[(6.5, 4.5), (2.5, 4.5), (2.5, 13.5), (11.5, 13.5), (11.5, 9.5)], false);
            p.l(7.0, 9.0, 13.5, 2.5);
            p.poly(&[(9.5, 2.5), (13.5, 2.5), (13.5, 6.5)], false);
        }
        Icon::More => {
            p.dot(3.0, 8.0, 1.2);
            p.dot(8.0, 8.0, 1.2);
            p.dot(13.0, 8.0, 1.2);
        }
        Icon::Settings => {
            p.circle(8.0, 8.0, 2.2);
            p.circle(8.0, 8.0, 4.8);
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                let (c, s) = (a.cos(), a.sin());
                p.l(8.0 + c * 5.0, 8.0 + s * 5.0, 8.0 + c * 6.6, 8.0 + s * 6.6);
            }
        }
        Icon::Minimize => p.l(3.0, 8.0, 13.0, 8.0),
        Icon::Maximize => p.rr(3.0, 3.0, 10.0, 10.0, 1.5),
        Icon::Restore => {
            p.rr(3.0, 5.0, 8.0, 8.0, 1.3);
            p.poly(
                &[
                    (5.0, 5.0),
                    (5.0, 4.0),
                    (6.0, 3.0),
                    (12.0, 3.0),
                    (13.0, 4.0),
                    (13.0, 10.0),
                    (12.0, 11.0),
                    (11.0, 11.0),
                ],
                false,
            );
        }
        Icon::ChevronDown => p.poly(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)], false),
        Icon::Check => p.poly(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)], false),
        Icon::Folder => {
            p.poly(&[(1.5, 3.5), (6.0, 3.5), (7.5, 5.0), (14.5, 5.0), (14.5, 13.0), (1.5, 13.0)], true);
            p.l(1.5, 7.0, 14.5, 7.0);
        }
        Icon::Print => {
            p.rr(1.5, 6.0, 13.0, 6.0, 1.5);
            p.poly(&[(4.5, 6.0), (4.5, 2.5), (11.5, 2.5), (11.5, 6.0)], false);
            p.poly(&[(4.5, 10.0), (4.5, 14.0), (11.5, 14.0), (11.5, 10.0)], true);
        }
        Icon::OpenWith => {
            p.poly(
                &[
                    (7.0, 3.5),
                    (3.5, 3.5),
                    (2.5, 4.5),
                    (2.5, 12.5),
                    (3.5, 13.5),
                    (11.5, 13.5),
                    (12.5, 12.5),
                    (12.5, 9.0),
                ],
                false,
            );
            p.l(7.5, 8.5, 13.5, 2.5);
            p.poly(&[(9.5, 2.5), (13.5, 2.5), (13.5, 6.5)], false);
        }
        Icon::Picture => {
            p.rr(1.5, 2.5, 13.0, 11.0, 2.0);
            p.circle(5.5, 6.0, 1.3);
            p.poly(&[(2.0, 12.5), (6.5, 8.5), (9.0, 10.5), (11.0, 8.5), (14.0, 11.5)], false);
        }
        Icon::Scissors => {
            p.circle(4.5, 11.5, 2.2);
            p.circle(11.5, 11.5, 2.2);
            p.l(5.8, 9.7, 11.5, 1.5);
            p.l(10.2, 9.7, 4.5, 1.5);
        }
        Icon::Trash => {
            p.l(2.5, 4.0, 13.5, 4.0);
            p.poly(&[(6.0, 4.0), (6.5, 2.0), (9.5, 2.0), (10.0, 4.0)], false);
            p.poly(&[(3.8, 4.0), (4.8, 14.0), (11.2, 14.0), (12.2, 4.0)], false);
        }
        Icon::Pin => {
            // Push pin: cap, body flaring into a collar, then the needle.
            p.l(5.0, 1.5, 11.0, 1.5);
            p.poly(&[(6.5, 1.5), (6.5, 5.5), (4.0, 9.0), (12.0, 9.0), (9.5, 5.5), (9.5, 1.5)], false);
            p.l(8.0, 9.0, 8.0, 14.5);
        }
        Icon::Aspect => {
            // Frame with an arrowhead in two opposite corners.
            p.rr(1.5, 2.5, 13.0, 11.0, 1.8);
            p.poly(&[(4.5, 8.0), (4.5, 5.5), (7.0, 5.5)], false);
            p.poly(&[(11.5, 8.0), (11.5, 10.5), (9.0, 10.5)], false);
        }
    }
}

/// Draws `icon` with its top-left corner at `(x, y)`, `size` pixels square.
pub fn draw(c: &mut Canvas, icon: Icon, x: f32, y: f32, size: f32, color: Color) {
    let rect = Rect::new(x.floor() as i32 - 1, y.floor() as i32 - 1, size.ceil() as i32 + 3, size.ceil() as i32 + 3);
    let mut m = Mask::new(rect);
    let s = size / 16.0;
    let r = (s * 0.55).max(0.5);
    let mut pen = Pen { m: &mut m, ox: x, oy: y, s, r };
    shape(icon, &mut pen);
    c.blend_mask(&m, color);
}

/// Draws an icon centred in `r`.
pub fn draw_centered(c: &mut Canvas, icon: Icon, r: Rect, size: f32, color: Color) {
    let x = r.x as f32 + (r.w as f32 - size) / 2.0;
    let y = r.y as f32 + (r.h as f32 - size) / 2.0;
    draw(c, icon, x.round(), y.round(), size, color);
}

/// Kirie's application logo: an accent tile with a paper "cut" folded corner and scissors.
pub fn app_logo(size: u32) -> Image {
    let mut img = Image::new(size, size);
    let n = size as i32;
    {
        let mut c = Canvas::new(&mut img.pixels, n, n);
        let s = size as f32;
        let pad = s * 0.06;
        let r = s * 0.22;
        // Background tile with a vertical gradient (deep indigo to coral).
        let top = Color::hex(0x4F46E5);
        let bottom = Color::hex(0xF43F5E);
        let mut tile = Mask::new(Rect::new(0, 0, n, n));
        tile.fill_round_rect(pad, pad, s - 2.0 * pad, s - 2.0 * pad, r);
        for y in 0..n {
            let col = top.mix(bottom, y as f32 / s);
            let mut row = Mask::new(Rect::new(0, y, n, 1));
            row.data.copy_from_slice(&tile.data[(y * n) as usize..((y + 1) * n) as usize]);
            c.blend_mask(&row, col);
        }
        // White paper sheet with a folded corner.
        let mut sheet = Mask::new(Rect::new(0, 0, n, n));
        let (x0, y0, x1, y1) = (s * 0.27, s * 0.22, s * 0.73, s * 0.78);
        let f = s * 0.14;
        let poly = [(x0, y0), (x1 - f, y0), (x1, y0 + f), (x1, y1), (x0, y1)];
        let fill = crate::raster::polygon_mask(&poly, Rect::new(0, 0, n, n));
        for (d, v) in sheet.data.iter_mut().zip(fill.data.iter()) {
            *d = *v;
        }
        sheet.polyline(&poly, (s * 0.012).max(0.5), true);
        c.blend_mask(&sheet, Color::WHITE.with_alpha(240));
        let mut fold = Mask::new(Rect::new(0, 0, n, n));
        let fpoly = [(x1 - f, y0), (x1 - f, y0 + f), (x1, y0 + f)];
        let ff = crate::raster::polygon_mask(&fpoly, Rect::new(0, 0, n, n));
        fold.data.copy_from_slice(&ff.data);
        c.blend_mask(&fold, Color::hex(0xC7D2FE));
        // Dashed cut line across the sheet.
        let mut cut = Mask::new(Rect::new(0, 0, n, n));
        let lw = (s * 0.035).max(0.8);
        let (cy, steps) = (s * 0.55, 4);
        let seg = (x1 - x0 - s * 0.06) / (steps as f32 * 2.0 - 1.0);
        for i in 0..steps {
            let a = x0 + s * 0.03 + i as f32 * seg * 2.0;
            cut.capsule(a, cy, a + seg, cy, lw);
        }
        c.blend_mask(&cut, Color::hex(0xF43F5E));
    }
    img
}
