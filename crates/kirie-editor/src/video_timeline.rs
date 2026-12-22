//! Geometry of the video editor: the time scale of the timeline, its trim handles, the boxes
//! dragged over the frame, and the filmstrip picture. Pure logic, no window state.

use std::sync::Arc;

use kirie_core::raster::{Color, Rect};
use kirie_core::Image;
use kirie_record::scale::resize;

/// Time scale of the timeline: `duration` spread over the pixels `x .. x + w`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    pub x: i32,
    pub w: i32,
    pub duration: i64,
}

impl Scale {
    pub fn x_of(&self, t: i64) -> i32 {
        if self.duration <= 0 {
            return self.x;
        }
        let k = t.clamp(0, self.duration) as f64 / self.duration as f64;
        self.x + (k * self.w.max(0) as f64).round() as i32
    }

    pub fn t_of(&self, x: i32) -> i64 {
        if self.w <= 0 {
            return 0;
        }
        let k = ((x - self.x) as f64 / self.w as f64).clamp(0.0, 1.0);
        (k * self.duration.max(0) as f64) as i64
    }
}

/// Width of the trim handles of a part `w` pixels wide (a third of it at most, so there is
/// always something left to click on).
pub fn handle_width(w: i32, full: i32) -> i32 {
    full.min(w / 3).max(1)
}

/// The trim handle at `x`: `(part, true for its start)`. `parts` holds the left and right pixel
/// of every part. Inside a part its own handles win; in a gap, the nearest edge within `slop`.
pub fn handle_at(parts: &[(i32, i32)], x: i32, full: i32, slop: i32) -> Option<(usize, bool)> {
    if let Some(i) = parts.iter().position(|p| x >= p.0 && x < p.1) {
        let (a, b) = parts[i];
        let hw = handle_width(b - a, full);
        return if x < a + hw {
            Some((i, true))
        } else if x >= b - hw {
            Some((i, false))
        } else {
            None
        };
    }
    let mut best: Option<(i32, usize, bool)> = None;
    for (i, &(a, b)) in parts.iter().enumerate() {
        for (edge, start) in [(a, true), (b, false)] {
            let d = (x - edge).abs();
            if d <= slop && best.map(|(bd, _, _)| d < bd).unwrap_or(true) {
                best = Some((d, i, start));
            }
        }
    }
    best.map(|(_, i, start)| (i, start))
}

/// What a drag of a box moves: any combination of its sides, or all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grip {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Grip {
    pub const MOVE: Grip = Grip { left: true, top: true, right: true, bottom: true };

    pub fn is_move(self) -> bool {
        self == Grip::MOVE
    }
}

/// The part of box `r` under a point: a side or corner within `tol`, or its inside.
pub fn grip_at(r: Rect, x: i32, y: i32, tol: i32) -> Option<Grip> {
    if !r.inflate(tol).contains(x, y) {
        return None;
    }
    // In a box smaller than both margins the nearest side wins.
    let (dl, dr) = ((x - r.x).abs(), (x - r.right()).abs());
    let (dt, db) = ((y - r.y).abs(), (y - r.bottom()).abs());
    let g = Grip {
        left: dl <= tol && dl <= dr,
        right: dr <= tol && dr < dl,
        top: dt <= tol && dt <= db,
        bottom: db <= tol && db < dt,
    };
    if g.left || g.right || g.top || g.bottom {
        Some(g)
    } else {
        Some(Grip::MOVE)
    }
}

/// `v` between `lo` and `hi`; never panics (an inverted range resolves to `lo`).
fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
    v.min(hi).max(lo)
}

/// Box `r` after dragging `grip` by `(dx, dy)`: inside `bounds`, `min` pixels per side or more
/// (less only when the bounds are smaller).
pub fn drag_box(r: Rect, grip: Grip, dx: i32, dy: i32, bounds: Rect, min: i32) -> Rect {
    if grip.is_move() {
        let x = clampi(r.x + dx, bounds.x, bounds.right() - r.w);
        let y = clampi(r.y + dy, bounds.y, bounds.bottom() - r.h);
        return Rect::new(x, y, r.w, r.h);
    }
    let (min_w, min_h) = (min.min(bounds.w), min.min(bounds.h));
    let (mut l, mut t, mut rr, mut b) = (r.x, r.y, r.right(), r.bottom());
    if grip.left {
        l = clampi(l + dx, bounds.x, rr - min_w);
    }
    if grip.right {
        rr = clampi(rr + dx, l + min_w, bounds.right());
    }
    if grip.top {
        t = clampi(t + dy, bounds.y, b - min_h);
    }
    if grip.bottom {
        b = clampi(b + dy, t + min_h, bounds.bottom());
    }
    Rect::from_ltrb(l, t, rr, b)
}

/// `r` with even coordinates and sides (what the H.264 encoder needs), never larger. A side on
/// the edge of an odd-sized frame loses its last pixel.
pub fn even(r: Rect) -> Rect {
    let x = (r.x + 1) & !1;
    let y = (r.y + 1) & !1;
    Rect::new(x, y, ((r.right() - x) & !1).max(2), ((r.bottom() - y) & !1).max(2))
}

/// Maps between the pixels of the video and the pixels it occupies on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMap {
    /// Area of the video that is visible, in source pixels.
    pub src: Rect,
    /// Where it is on screen.
    pub dst: Rect,
}

impl FrameMap {
    pub fn to_src(self, x: i32, y: i32) -> (i32, i32) {
        let (dw, dh) = (self.dst.w.max(1) as f64, self.dst.h.max(1) as f64);
        let sx = self.src.x as f64 + (x - self.dst.x) as f64 * self.src.w as f64 / dw;
        let sy = self.src.y as f64 + (y - self.dst.y) as f64 * self.src.h as f64 / dh;
        (sx.round() as i32, sy.round() as i32)
    }

    pub fn to_screen(self, r: Rect) -> Rect {
        let kx = self.dst.w as f64 / self.src.w.max(1) as f64;
        let ky = self.dst.h as f64 / self.src.h.max(1) as f64;
        let px = |x: i32| self.dst.x + ((x - self.src.x) as f64 * kx).round() as i32;
        let py = |y: i32| self.dst.y + ((y - self.src.y) as f64 * ky).round() as i32;
        Rect::from_ltrb(px(r.x), py(r.y), px(r.right()), py(r.bottom()))
    }
}

/// Lays the thumbnails side by side over `w`×`h` pixels, each tile showing the moment at its
/// centre. `thumbs` holds `(time, picture)`; gaps are filled with `bg`.
pub fn compose_strip(thumbs: &[(i64, Arc<Image>)], duration: i64, w: i32, h: i32, bg: Color) -> Image {
    let mut out = Image::filled(w.max(0) as u32, h.max(0) as u32, bg);
    let Some((_, first)) = thumbs.first() else { return out };
    if w <= 0 || h <= 0 || first.is_empty() {
        return out;
    }
    let tile = ((first.width as f64 * h as f64 / first.height as f64).round() as i32).clamp(8, w.max(8));
    let small: Vec<Image> = thumbs.iter().map(|(_, t)| resize(t, tile as u32, h as u32)).collect();
    let mut x = 0;
    while x < w {
        let mid = ((x + tile / 2).min(w) as f64 / w as f64 * duration as f64) as i64;
        let pick = thumbs.iter().enumerate().min_by_key(|(_, (t, _))| (t - mid).abs()).map(|(i, _)| i).unwrap_or(0);
        let n = tile.min(w - x) as usize;
        for y in 0..h as usize {
            let s = y * tile as usize;
            let d = y * w as usize + x as usize;
            out.pixels[d..d + n].copy_from_slice(&small[pick].pixels[s..s + n]);
        }
        x += tile;
    }
    out
}

/// The look of cut parts: `strip` faded towards `bg`, with diagonal lines of `line`.
pub fn cut_strip(strip: &Image, bg: Color, line: Color, pitch: i32) -> Image {
    let mut out = strip.clone();
    let w = strip.width as usize;
    if w == 0 {
        return out;
    }
    let pitch = pitch.max(4) as usize;
    for (i, p) in out.pixels.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        let faded = Color(*p | 0xFF00_0000).mix(bg, 0.72);
        *p = if (x + y) % pitch == 0 { faded.mix(line, 0.35) } else { faded }.with_alpha(255).premul();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 10_000_000;

    #[test]
    fn time_maps_to_pixels_and_back() {
        let s = Scale { x: 100, w: 500, duration: 10 * S };
        assert_eq!(s.x_of(0), 100);
        assert_eq!(s.x_of(5 * S), 350);
        assert_eq!(s.x_of(99 * S), 600);
        assert_eq!(s.t_of(350), 5 * S);
        assert_eq!(s.t_of(0), 0);
        assert_eq!(s.t_of(9999), 10 * S);
        let empty = Scale { x: 5, w: 0, duration: 0 };
        assert_eq!(empty.x_of(S), 5);
        assert_eq!(empty.t_of(50), 0);
    }

    #[test]
    fn handles_belong_to_the_part_under_the_pointer() {
        // Two parts that touch, then a gap, then a third one.
        let parts = [(0, 100), (100, 200), (300, 400)];
        assert_eq!(handle_at(&parts, 3, 10, 6), Some((0, true)));
        assert_eq!(handle_at(&parts, 50, 10, 6), None);
        assert_eq!(handle_at(&parts, 99, 10, 6), Some((0, false)));
        assert_eq!(handle_at(&parts, 100, 10, 6), Some((1, true)));
        assert_eq!(handle_at(&parts, 204, 10, 6), Some((1, false)));
        assert_eq!(handle_at(&parts, 296, 10, 6), Some((2, true)));
        assert_eq!(handle_at(&parts, 250, 10, 6), None);
    }

    #[test]
    fn short_parts_keep_a_middle() {
        assert_eq!(handle_width(9, 10), 3);
        assert_eq!(handle_width(100, 10), 10);
        assert_eq!(handle_width(1, 10), 1);
        assert_eq!(handle_at(&[(0, 9)], 4, 10, 6), None);
    }

    #[test]
    fn grips() {
        let r = Rect::new(100, 100, 200, 100);
        let nw = grip_at(r, 98, 103, 8).unwrap_or(Grip::MOVE);
        assert!(nw.left && nw.top && !nw.right && !nw.bottom);
        let e = grip_at(r, 300, 150, 8).unwrap_or(Grip::MOVE);
        assert!(e.right && !e.left && !e.top && !e.bottom);
        assert_eq!(grip_at(r, 200, 150, 8), Some(Grip::MOVE));
        assert_eq!(grip_at(r, 50, 150, 8), None);
    }

    #[test]
    fn boxes_stay_inside_and_never_vanish() {
        let bounds = Rect::new(0, 0, 100, 80);
        let r = Rect::new(10, 10, 40, 40);
        assert_eq!(drag_box(r, Grip::MOVE, 500, -500, bounds, 16), Rect::new(60, 0, 40, 40));
        let left = Grip { left: true, top: false, right: false, bottom: false };
        assert_eq!(drag_box(r, left, 500, 0, bounds, 16), Rect::new(34, 10, 16, 40));
        assert_eq!(drag_box(r, left, -500, 0, bounds, 16), Rect::new(0, 10, 50, 40));
        let se = Grip { left: false, top: false, right: true, bottom: true };
        assert_eq!(drag_box(r, se, 500, 500, bounds, 16), Rect::new(10, 10, 90, 70));
        assert_eq!(drag_box(r, se, -500, -500, bounds, 16), Rect::new(10, 10, 16, 16));
    }

    #[test]
    fn even_boxes_never_grow() {
        assert_eq!(even(Rect::new(3, 4, 11, 11)), Rect::new(4, 4, 10, 10));
        assert_eq!(even(Rect::new(0, 0, 100, 50)), Rect::new(0, 0, 100, 50));
        assert_eq!(even(Rect::new(0, 0, 101, 51)), Rect::new(0, 0, 100, 50));
    }

    #[test]
    fn frame_mapping() {
        let m = FrameMap { src: Rect::new(100, 50, 400, 200), dst: Rect::new(10, 20, 200, 100) };
        assert_eq!(m.to_src(10, 20), (100, 50));
        assert_eq!(m.to_src(110, 70), (300, 150));
        assert_eq!(m.to_screen(Rect::new(300, 150, 200, 100)), Rect::new(110, 70, 100, 50));
    }

    #[test]
    fn strip_shows_the_nearest_moment() {
        let red = Arc::new(Image::filled(10, 10, Color::hex(0xFF0000)));
        let blue = Arc::new(Image::filled(10, 10, Color::hex(0x0000FF)));
        let s = compose_strip(&[(0, red), (10 * S, blue)], 10 * S, 45, 10, Color::BLACK);
        assert_eq!((s.width, s.height), (45, 10));
        assert_eq!(s.pixels[0], 0xFFFF_0000);
        assert_eq!(s.pixels[44], 0xFF00_00FF);
        let empty = compose_strip(&[], S, 4, 4, Color::BLACK);
        assert_eq!(empty.pixels[0], 0xFF00_0000);
        assert_eq!(cut_strip(&s, Color::WHITE, Color::BLACK, 6).pixels.len(), s.pixels.len());
    }
}
