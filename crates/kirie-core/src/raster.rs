//! A tiny anti-aliased software rasterizer.
//!
//! Pixels are `u32` values laid out as `0xAARRGGBB` with **premultiplied** alpha, which is
//! exactly the byte order (B, G, R, A) of a 32-bit top-down GDI DIB section. Everything Kirie
//! draws (toolbars, icons, ink strokes) goes through this module, so the UI needs neither a GPU
//! device nor a UI framework.

/// Integer rectangle (x, y, width, height).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_ltrb(l: i32, t: i32, r: i32, b: i32) -> Self {
        Self { x: l, y: t, w: r - l, h: b - t }
    }

    /// Rectangle spanned by two corner points, in any order.
    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let l = self.x.max(o.x);
        let t = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= l || b <= t {
            Rect::default()
        } else {
            Rect::from_ltrb(l, t, r, b)
        }
    }

    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::from_ltrb(
            self.x.min(o.x),
            self.y.min(o.y),
            self.right().max(o.right()),
            self.bottom().max(o.bottom()),
        )
    }

    pub fn inflate(&self, d: i32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2 * d, self.h + 2 * d)
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

/// Straight (non-premultiplied) ARGB colour, `0xAARRGGBB`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub const TRANSPARENT: Color = Color(0);
    pub const WHITE: Color = Color(0xFFFF_FFFF);
    pub const BLACK: Color = Color(0xFF00_0000);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color(0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> Self {
        Color(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    /// Opaque colour from `0xRRGGBB`.
    pub const fn hex(v: u32) -> Self {
        Color(0xFF00_0000 | (v & 0x00FF_FFFF))
    }

    pub const fn a(self) -> u8 {
        (self.0 >> 24) as u8
    }

    pub const fn r(self) -> u8 {
        (self.0 >> 16) as u8
    }

    pub const fn g(self) -> u8 {
        (self.0 >> 8) as u8
    }

    pub const fn b(self) -> u8 {
        self.0 as u8
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Color((self.0 & 0x00FF_FFFF) | ((a as u32) << 24))
    }

    /// Premultiplied pixel value of this colour.
    pub fn premul(self) -> u32 {
        let a = self.0 >> 24;
        if a == 255 {
            self.0
        } else {
            scale(self.0 | 0xFF00_0000, a)
        }
    }

    /// Linear blend between two colours (`t` in 0..=1).
    pub fn mix(self, o: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let f = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * t).round() as u8 };
        Color::argb(f(self.a(), o.a()), f(self.r(), o.r()), f(self.g(), o.g()), f(self.b(), o.b()))
    }

    /// Relative luminance in 0..=1 (sRGB approximation).
    pub fn luma(self) -> f32 {
        (0.2126 * self.r() as f32 + 0.7152 * self.g() as f32 + 0.0722 * self.b() as f32) / 255.0
    }

    /// `#RRGGBB` (alpha dropped).
    pub fn to_hex_string(self) -> String {
        format!("#{:06X}", self.0 & 0x00FF_FFFF)
    }

    /// Parses `#RRGGBB` or `RRGGBB`.
    pub fn parse_hex(s: &str) -> Option<Color> {
        let s = s.trim().trim_start_matches('#');
        if s.len() != 6 {
            return None;
        }
        u32::from_str_radix(s, 16).ok().map(Color::hex)
    }

    /// GDI `COLORREF` (`0x00BBGGRR`).
    pub fn colorref(self) -> u32 {
        (self.r() as u32) | ((self.g() as u32) << 8) | ((self.b() as u32) << 16)
    }
}

/// Multiplies all four channels of a pixel by `k / 255`.
#[inline]
pub fn scale(p: u32, k: u32) -> u32 {
    let rb = (p & 0x00FF_00FF) * k + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
    let ag = ((p >> 8) & 0x00FF_00FF) * k + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00FF_00FF)) & 0xFF00_FF00;
    rb | ag
}

/// Premultiplied source-over.
#[inline]
pub fn over(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        src
    } else if sa == 0 {
        dst
    } else {
        src.wrapping_add(scale(dst, 255 - sa))
    }
}

/// Darkens an opaque pixel (used by the overlay dimming).
#[inline]
pub fn dim(p: u32, k: u32) -> u32 {
    scale(p, k) | 0xFF00_0000
}

/// Multiply blend of an opaque pixel with a colour at a given coverage (used by the highlighter).
#[inline]
pub fn multiply(dst: u32, color: Color, cov: u32) -> u32 {
    let ch = |d: u32, c: u32| -> u32 {
        let m = d * c / 255;
        (d * (255 - cov) + m * cov) / 255
    };
    let r = ch((dst >> 16) & 0xFF, color.r() as u32);
    let g = ch((dst >> 8) & 0xFF, color.g() as u32);
    let b = ch(dst & 0xFF, color.b() as u32);
    (dst & 0xFF00_0000) | (r << 16) | (g << 8) | b
}

#[inline]
fn cov_from_sd(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

/// Signed distance from point to a rounded rectangle given by centre/half-size/radius.
#[inline]
fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let r = r.min(hw).min(hh).max(0.0);
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Distance from point to segment.
#[inline]
pub fn seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (pax, pay) = (px - ax, py - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let len2 = bax * bax + bay * bay;
    let h = if len2 > 0.0 { ((pax * bax + pay * bay) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

fn bbox_f(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    let l = x0.min(x1).floor() as i32 - 1;
    let t = y0.min(y1).floor() as i32 - 1;
    let r = x0.max(x1).ceil() as i32 + 1;
    let b = y0.max(y1).ceil() as i32 + 1;
    Rect::from_ltrb(l, t, r, b)
}

/// A mutable view over a pixel buffer that represents the area `(origin_x, origin_y, width,
/// height)` of some coordinate space. All drawing calls take coordinates in that space.
pub struct Canvas<'a> {
    px: &'a mut [u32],
    stride: usize,
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], width: i32, height: i32) -> Self {
        Self::with_origin(px, width, height, 0, 0)
    }

    pub fn with_origin(px: &'a mut [u32], width: i32, height: i32, ox: i32, oy: i32) -> Self {
        debug_assert!(px.len() >= (width.max(0) * height.max(0)) as usize);
        Self {
            px,
            stride: width.max(0) as usize,
            origin_x: ox,
            origin_y: oy,
            width,
            height,
            clip: Rect::new(ox, oy, width, height),
        }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(self.origin_x, self.origin_y, self.width, self.height)
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&self.bounds());
    }

    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        self.px
    }

    #[inline]
    fn idx(&self, x: i32, y: i32) -> usize {
        (y - self.origin_y) as usize * self.stride + (x - self.origin_x) as usize
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if self.bounds().contains(x, y) {
            self.px[self.idx(x, y)]
        } else {
            0
        }
    }

    /// Overwrites (no blending) every pixel of `r` with a premultiplied value.
    pub fn set_rect(&mut self, r: Rect, value: u32) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let i = self.idx(r.x, y);
            self.px[i..i + r.w as usize].fill(value);
        }
    }

    pub fn clear(&mut self, color: Color) {
        let c = self.clip;
        self.set_rect(c, color.premul());
    }

    /// Blends a solid colour over an axis-aligned rectangle.
    pub fn fill_rect(&mut self, r: Rect, color: Color) {
        let src = color.premul();
        if src >> 24 == 255 {
            self.set_rect(r, src);
            return;
        }
        let r = r.intersect(&self.clip);
        if r.is_empty() || src == 0 {
            return;
        }
        for y in r.y..r.bottom() {
            let i = self.idx(r.x, y);
            for p in &mut self.px[i..i + r.w as usize] {
                *p = over(*p, src);
            }
        }
    }

    /// Blends one premultiplied pixel (ignored outside the clip).
    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, src: u32) {
        if self.clip.contains(x, y) {
            let i = self.idx(x, y);
            self.px[i] = over(self.px[i], src);
        }
    }

    #[inline]
    fn blend_cov(&mut self, x: i32, y: i32, src: u32, cov: f32) {
        if cov <= 0.0 {
            return;
        }
        let i = self.idx(x, y);
        let s = if cov >= 1.0 { src } else { scale(src, (cov * 255.0 + 0.5) as u32) };
        self.px[i] = over(self.px[i], s);
    }

    fn fill_cov(&mut self, bbox: Rect, color: Color, cov: impl Fn(f32, f32) -> f32) {
        let r = bbox.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        let src = color.premul();
        for y in r.y..r.bottom() {
            let py = y as f32 + 0.5;
            for x in r.x..r.right() {
                let c = cov(x as f32 + 0.5, py);
                self.blend_cov(x, y, src, c);
            }
        }
    }

    pub fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        self.fill_cov(bbox_f(x, y, x + w, y + h), color, |px, py| {
            cov_from_sd(sd_round_rect(px, py, cx, cy, hw, hh, r))
        });
    }

    /// Stroke drawn on the inside of the rounded rectangle.
    pub fn stroke_round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        t: f32,
        color: Color,
    ) {
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        self.fill_cov(bbox_f(x, y, x + w, y + h), color, |px, py| {
            let d = sd_round_rect(px, py, cx, cy, hw, hh, r);
            cov_from_sd(d) - cov_from_sd(d + t)
        });
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: Color) {
        self.fill_cov(bbox_f(cx - r, cy - r, cx + r, cy + r), color, |px, py| {
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
            cov_from_sd(d)
        });
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, t: f32, color: Color) {
        self.fill_cov(bbox_f(cx - r, cy - r, cx + r, cy + r), color, |px, py| {
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
            cov_from_sd(d) - cov_from_sd(d + t)
        });
    }

    /// Anti-aliased line with round caps.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color) {
        let hw = width / 2.0;
        let bb = bbox_f(x0, y0, x1, y1).inflate(hw.ceil() as i32 + 1);
        self.fill_cov(bb, color, |px, py| cov_from_sd(seg_dist(px, py, x0, y0, x1, y1) - hw));
    }

    /// Soft drop shadow approximation for a rounded rectangle.
    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, spread: f32, alpha: u8) {
        if spread <= 0.0 {
            return;
        }
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        let a = alpha as f32 / 255.0;
        let color = Color::BLACK;
        self.fill_cov(bbox_f(x - spread, y - spread, x + w + spread, y + h + spread), color, |px, py| {
            let d = sd_round_rect(px, py, cx, cy, hw, hh, r);
            if d <= 0.0 {
                a
            } else {
                let t = 1.0 - (d / spread).min(1.0);
                a * t * t
            }
        });
    }

    /// Blends a premultiplied image placed at `(dx, dy)`.
    pub fn blit(&mut self, src: &[u32], sw: i32, sh: i32, dx: i32, dy: i32) {
        let r = Rect::new(dx, dy, sw, sh).intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let si = ((y - dy) * sw + (r.x - dx)) as usize;
            let di = self.idx(r.x, y);
            let s = &src[si..si + r.w as usize];
            let d = &mut self.px[di..di + r.w as usize];
            for (dp, sp) in d.iter_mut().zip(s) {
                *dp = over(*dp, *sp);
            }
        }
    }

    /// Copies a premultiplied image placed at `(dx, dy)` without blending.
    pub fn copy_from(&mut self, src: &[u32], sw: i32, sh: i32, dx: i32, dy: i32) {
        let r = Rect::new(dx, dy, sw, sh).intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let si = ((y - dy) * sw + (r.x - dx)) as usize;
            let di = self.idx(r.x, y);
            self.px[di..di + r.w as usize].copy_from_slice(&src[si..si + r.w as usize]);
        }
    }

    /// Blends `color` through a coverage mask.
    pub fn blend_mask(&mut self, m: &Mask, color: Color) {
        let r = m.rect.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        let src = color.premul();
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let c = m.data[((y - m.rect.y) * m.rect.w + (x - m.rect.x)) as usize];
                if c != 0 {
                    let i = self.idx(x, y);
                    let s = if c == 255 { src } else { scale(src, c as u32) };
                    self.px[i] = over(self.px[i], s);
                }
            }
        }
    }

    /// Forces alpha to 255 inside `r` (useful after GDI calls that clear alpha).
    pub fn make_opaque(&mut self, r: Rect) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let i = self.idx(r.x, y);
            for p in &mut self.px[i..i + r.w as usize] {
                *p |= 0xFF00_0000;
            }
        }
    }
}

/// 8-bit coverage mask. Shapes added to it combine with `max`, so overlapping parts of one
/// stroke never double-blend (important for translucent ink).
#[derive(Clone, Debug, Default)]
pub struct Mask {
    pub rect: Rect,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn new(rect: Rect) -> Self {
        let n = (rect.w.max(0) * rect.h.max(0)) as usize;
        Self { rect, data: vec![0; n] }
    }

    pub fn clear(&mut self) {
        self.data.fill(0);
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u8 {
        if self.rect.contains(x, y) {
            self.data[((y - self.rect.y) * self.rect.w + (x - self.rect.x)) as usize]
        } else {
            0
        }
    }

    /// Accumulates coverage for the area `bbox`, returning the touched rectangle.
    pub fn apply(&mut self, bbox: Rect, cov: impl Fn(f32, f32) -> f32) -> Rect {
        let r = bbox.intersect(&self.rect);
        if r.is_empty() {
            return r;
        }
        for y in r.y..r.bottom() {
            let py = y as f32 + 0.5;
            let row = ((y - self.rect.y) * self.rect.w) as usize;
            for x in r.x..r.right() {
                let c = cov(x as f32 + 0.5, py);
                if c > 0.0 {
                    let v = (c.min(1.0) * 255.0 + 0.5) as u8;
                    let i = row + (x - self.rect.x) as usize;
                    if v > self.data[i] {
                        self.data[i] = v;
                    }
                }
            }
        }
        r
    }

    pub fn capsule(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> Rect {
        let bb = bbox_f(x0, y0, x1, y1).inflate(radius.ceil() as i32 + 1);
        self.apply(bb, |px, py| cov_from_sd(seg_dist(px, py, x0, y0, x1, y1) - radius))
    }

    /// Flat, chisel-like segment (rectangle tip) used by the highlighter.
    pub fn chisel(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, hw: f32, hh: f32) -> Rect {
        let bb = bbox_f(x0, y0, x1, y1).inflate(hw.max(hh).ceil() as i32 + 1);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = dx * dx + dy * dy;
        self.apply(bb, |px, py| {
            let t = if len2 > 0.0 {
                (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (cx, cy) = (x0 + dx * t, y0 + dy * t);
            let qx = (px - cx).abs() - hw;
            let qy = (py - cy).abs() - hh;
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0);
            cov_from_sd(d)
        })
    }

    pub fn polyline(&mut self, pts: &[(f32, f32)], radius: f32, closed: bool) -> Rect {
        let mut touched = Rect::default();
        if pts.len() == 1 {
            let (x, y) = pts[0];
            return self.capsule(x, y, x, y, radius);
        }
        for w in pts.windows(2) {
            touched = touched.union(&self.capsule(w[0].0, w[0].1, w[1].0, w[1].1, radius));
        }
        if closed && pts.len() > 2 {
            let (a, b) = (pts[pts.len() - 1], pts[0]);
            touched = touched.union(&self.capsule(a.0, a.1, b.0, b.1, radius));
        }
        touched
    }

    pub fn ring_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32) -> Rect {
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        let ht = t / 2.0;
        self.apply(bbox_f(x, y, x + w, y + h).inflate(ht.ceil() as i32 + 1), |px, py| {
            let d = sd_round_rect(px, py, cx, cy, hw, hh, r).abs() - ht;
            cov_from_sd(d)
        })
    }

    pub fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) -> Rect {
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        self.apply(bbox_f(x, y, x + w, y + h), |px, py| {
            cov_from_sd(sd_round_rect(px, py, cx, cy, hw, hh, r))
        })
    }

    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, t: f32) -> Rect {
        let ht = t / 2.0;
        let e = r + ht;
        self.apply(bbox_f(cx - e, cy - e, cx + e, cy + e), |px, py| {
            let d = (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs() - ht;
            cov_from_sd(d)
        })
    }

    pub fn disc(&mut self, cx: f32, cy: f32, r: f32) -> Rect {
        self.apply(bbox_f(cx - r, cy - r, cx + r, cy + r), |px, py| {
            cov_from_sd(((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r)
        })
    }

    /// Arc from angle `a0` to `a1` (radians, clockwise in screen space).
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, t: f32) -> Rect {
        let steps = (((a1 - a0).abs() * r) / 1.5).ceil().max(4.0) as usize;
        let pts: Vec<(f32, f32)> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                (cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        self.polyline(&pts, t / 2.0, false)
    }
}

/// Scanline polygon fill (even-odd) into a 0/255 mask covering `rect`.
pub fn polygon_mask(pts: &[(f32, f32)], rect: Rect) -> Mask {
    let mut m = Mask::new(rect);
    if pts.len() < 3 || rect.is_empty() {
        return m;
    }
    let mut xs: Vec<f32> = Vec::with_capacity(16);
    for y in rect.y..rect.bottom() {
        let py = y as f32 + 0.5;
        xs.clear();
        let n = pts.len();
        for i in 0..n {
            let (ax, ay) = pts[i];
            let (bx, by) = pts[(i + 1) % n];
            if (ay <= py && by > py) || (by <= py && ay > py) {
                xs.push(ax + (py - ay) / (by - ay) * (bx - ax));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let row = ((y - rect.y) * rect.w) as usize;
        for pair in xs.chunks(2) {
            if pair.len() < 2 {
                break;
            }
            let x0 = (pair[0].round() as i32).max(rect.x);
            let x1 = (pair[1].round() as i32).min(rect.right());
            for x in x0..x1 {
                m.data[row + (x - rect.x) as usize] = 255;
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_identity_and_zero() {
        assert_eq!(scale(0x80FF_7F01, 255), 0x80FF_7F01);
        assert_eq!(scale(0xFFFF_FFFF, 0), 0);
    }

    #[test]
    fn over_opaque_replaces() {
        assert_eq!(over(0xFF00_0000, 0xFFFF_FFFF), 0xFFFF_FFFF);
        assert_eq!(over(0xFF12_3456, 0), 0xFF12_3456);
    }

    #[test]
    fn rect_ops() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Rect::new(5, 5, 5, 5));
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert!(a.contains(9, 9));
        assert!(!a.contains(10, 10));
    }

    #[test]
    fn polygon_fill_square() {
        let pts = [(1.0, 1.0), (5.0, 1.0), (5.0, 5.0), (1.0, 5.0)];
        let m = polygon_mask(&pts, Rect::new(0, 0, 6, 6));
        assert_eq!(m.get(2, 2), 255);
        assert_eq!(m.get(0, 0), 0);
    }

    #[test]
    fn color_hex_roundtrip() {
        let c = Color::hex(0x12AB34);
        assert_eq!(Color::parse_hex(&c.to_hex_string()), Some(c));
    }
}
