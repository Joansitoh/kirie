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
        Rect::from_ltrb(self.x.min(o.x), self.y.min(o.y), self.right().max(o.right()), self.bottom().max(o.bottom()))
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

/// Rounded rectangle, for shapes that treat its border and its inside differently.
#[derive(Clone, Copy)]
struct RoundRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// Corner radius, at most half of the shorter side.
    r: f32,
}

impl RoundRect {
    fn new(x: f32, y: f32, w: f32, h: f32, r: f32) -> RoundRect {
        RoundRect { x, y, w, h, r: r.min(w / 2.0).min(h / 2.0).max(0.0) }
    }

    /// Signed distance to the outline (negative inside).
    #[inline]
    fn distance(&self, px: f32, py: f32) -> f32 {
        let (hw, hh) = (self.w / 2.0, self.h / 2.0);
        sd_round_rect(px, py, self.x + hw, self.y + hh, hw, hh, self.r)
    }

    /// Pixels `start..end` of row `y` that are at least `depth` inside, leaving out some near the
    /// corners. Empty when `end <= start`.
    fn inner_span(&self, y: i32, depth: f32) -> (i32, i32) {
        let py = y as f32 + 0.5;
        let from_edge = (py - self.y).min(self.y + self.h - py);
        if from_edge < depth {
            return (0, 0);
        }
        let corner = self.r.max(depth);
        let dx = if from_edge >= corner { depth } else { corner };
        ((self.x + dx - 0.5).ceil() as i32, (self.x + self.w - dx - 0.5).floor() as i32 + 1)
    }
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
    /// No clip reaches further than this.
    limit: Rect,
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
            limit: Rect::new(ox, oy, width, height),
        }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(self.origin_x, self.origin_y, self.width, self.height)
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&self.limit);
    }

    pub fn reset_clip(&mut self) {
        self.clip = self.limit;
    }

    /// Restricts all further drawing to `r`, whatever clips are set later. For repainting a
    /// part of a surface that keeps the rest.
    pub fn set_limit(&mut self, r: Rect) {
        self.limit = r.intersect(&self.bounds());
        self.clip = self.clip.intersect(&self.limit);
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

    /// Like [`Canvas::fill_cov`] for shapes made from a rounded rectangle: at least `depth`
    /// inside of it the coverage is `inner`, so only the border needs `cov`.
    fn fill_rounded(
        &mut self,
        rr: RoundRect,
        bbox: Rect,
        depth: f32,
        inner: f32,
        color: Color,
        cov: impl Fn(f32) -> f32,
    ) {
        let b = bbox.intersect(&self.clip);
        if b.is_empty() {
            return;
        }
        let src = color.premul();
        let solid = if inner >= 1.0 { src } else { scale(src, (inner * 255.0 + 0.5) as u32) };
        for y in b.y..b.bottom() {
            let py = y as f32 + 0.5;
            let (a, e) = rr.inner_span(y, depth);
            let a = a.clamp(b.x, b.right());
            let e = e.clamp(a, b.right());
            for x in (b.x..a).chain(e..b.right()) {
                self.blend_cov(x, y, src, cov(rr.distance(x as f32 + 0.5, py)));
            }
            if solid != 0 && e > a {
                let i = self.idx(a, y);
                let row = &mut self.px[i..i + (e - a) as usize];
                if solid >> 24 == 255 {
                    row.fill(solid);
                } else {
                    row.iter_mut().for_each(|p| *p = over(*p, solid));
                }
            }
        }
    }

    pub fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
        let rr = RoundRect::new(x, y, w, h, r);
        self.fill_rounded(rr, bbox_f(x, y, x + w, y + h), 0.51, 1.0, color, cov_from_sd);
    }

    /// Stroke drawn on the inside of the rounded rectangle.
    pub fn stroke_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, color: Color) {
        let rr = RoundRect::new(x, y, w, h, r);
        self.fill_rounded(rr, bbox_f(x, y, x + w, y + h), t.max(0.0) + 0.51, 0.0, color, |d| {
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
        let a = alpha as f32 / 255.0;
        let rr = RoundRect::new(x, y, w, h, r);
        let bbox = bbox_f(x - spread, y - spread, x + w + spread, y + h + spread);
        self.fill_rounded(rr, bbox, 0.01, a, Color::BLACK, |d| {
            let t = 1.0 - (d.max(0.0) / spread).min(1.0);
            a * t * t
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
        self.apply_spans(bbox, |_| (i32::MIN, i32::MAX), cov)
    }

    /// Like [`Mask::apply`] when only the pixels `span(y)` (start, end) of each row can be covered.
    fn apply_spans(&mut self, bbox: Rect, span: impl Fn(i32) -> (i32, i32), cov: impl Fn(f32, f32) -> f32) -> Rect {
        let r = bbox.intersect(&self.rect);
        if r.is_empty() {
            return r;
        }
        for y in r.y..r.bottom() {
            let py = y as f32 + 0.5;
            let row = ((y - self.rect.y) * self.rect.w) as usize;
            let (a, b) = span(y);
            for x in r.x.max(a)..r.right().min(b) {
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
        // A long slanted line covers little of its bounding box: only visit the pixels close to
        // the infinite line through it.
        let (dx, dy) = (x1 - x0, y1 - y0);
        let slope = dx / dy;
        let reach = (radius + 1.5) * (1.0 + slope * slope).sqrt();
        let span = |y: i32| {
            if !reach.is_finite() {
                return (i32::MIN, i32::MAX);
            }
            let x = x0 + (y as f32 + 0.5 - y0) * slope;
            ((x - reach).floor() as i32, (x + reach).ceil() as i32)
        };
        self.apply_spans(bb, span, |px, py| cov_from_sd(seg_dist(px, py, x0, y0, x1, y1) - radius))
    }

    /// Flat, chisel-like segment (rectangle tip) used by the highlighter.
    pub fn chisel(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, hw: f32, hh: f32) -> Rect {
        let bb = bbox_f(x0, y0, x1, y1).inflate(hw.max(hh).ceil() as i32 + 1);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = dx * dx + dy * dy;
        self.apply(bb, |px, py| {
            let t = if len2 > 0.0 { (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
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
        let rr = RoundRect::new(x, y, w, h, r);
        let b = bbox_f(x, y, x + w, y + h).intersect(&self.rect);
        for y in b.y..b.bottom() {
            // The inside is plain; only the border needs its coverage worked out.
            let (a, e) = rr.inner_span(y, 0.51);
            let a = a.clamp(b.x, b.right());
            let e = e.clamp(a, b.right());
            let row = Rect::new(b.x, y, a - b.x, 1);
            self.apply(row, |px, py| cov_from_sd(rr.distance(px, py)));
            self.apply(Rect::new(e, y, b.right() - e, 1), |px, py| cov_from_sd(rr.distance(px, py)));
            let i = ((y - self.rect.y) * self.rect.w - self.rect.x) as isize;
            self.data[(i + a as isize) as usize..(i + e as isize) as usize].fill(255);
        }
        b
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

    /// The quick paths for the inside of shapes must not change a single pixel.
    #[test]
    fn rounded_shapes_match_their_definition() {
        let color = Color::argb(0xC0, 0x20, 0x90, 0xF0);
        for (x, y, w, h, r) in [
            (5.0, 4.0, 40.0, 30.0, 6.0),
            (3.3, 7.6, 41.5, 12.2, 9.0),
            (2.5, 2.5, 50.0, 40.0, 0.0),
            (9.0, 9.0, 3.0, 2.0, 5.0),
        ] {
            let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
            let sd = |px: f32, py: f32| sd_round_rect(px, py, cx, cy, hw, hh, r);
            for color in [color, color.with_alpha(255)] {
                let mut want = vec![0xFF80_4020u32; 60 * 50];
                let mut got = want.clone();
                Canvas::new(&mut want, 60, 50)
                    .fill_cov(bbox_f(x, y, x + w, y + h), color, |a, b| cov_from_sd(sd(a, b)));
                Canvas::new(&mut got, 60, 50).fill_round_rect(x, y, w, h, r, color);
                assert!(want == got, "fill {x} {y} {w} {h} {r}");
                Canvas::new(&mut want, 60, 50).fill_cov(bbox_f(x, y, x + w, y + h), color, |a, b| {
                    cov_from_sd(sd(a, b)) - cov_from_sd(sd(a, b) + 1.5)
                });
                Canvas::new(&mut got, 60, 50).stroke_round_rect(x, y, w, h, r, 1.5, color);
                assert!(want == got, "stroke {x} {y} {w} {h} {r}");
            }
            let mut want = Mask::new(Rect::new(1, 2, 57, 44));
            let mut got = want.clone();
            want.apply(bbox_f(x, y, x + w, y + h), |a, b| cov_from_sd(sd(a, b)));
            got.fill_round_rect(x, y, w, h, r);
            assert!(want.data == got.data, "mask {x} {y} {w} {h} {r}");
        }
    }

    #[test]
    fn slanted_lines_match_their_definition() {
        let lines = [
            (5.0, 5.0, 90.0, 60.0),
            (90.0, 8.0, 10.0, 70.0),
            (5.0, 40.0, 95.0, 40.0),
            (50.0, 5.0, 50.0, 75.0),
            (3.0, 40.0, 97.0, 41.0),
            (30.0, 30.0, 30.0, 30.0),
            (60.0, 5.0, 60.4, 70.0),
        ];
        for (x0, y0, x1, y1) in lines {
            for radius in [0.5, 2.0, 7.3] {
                let mut want = Mask::new(Rect::new(0, 0, 100, 80));
                let mut got = want.clone();
                want.apply(want.rect, |px, py| cov_from_sd(seg_dist(px, py, x0, y0, x1, y1) - radius));
                got.capsule(x0, y0, x1, y1, radius);
                assert!(want.data == got.data, "{x0} {y0} {x1} {y1} {radius}");
            }
        }
    }

    #[test]
    fn a_limit_outlasts_every_clip() {
        let mut px = vec![0u32; 100];
        let mut c = Canvas::new(&mut px, 10, 10);
        c.set_limit(Rect::new(2, 2, 3, 3));
        c.fill_rect(Rect::new(0, 0, 10, 10), Color::WHITE);
        c.set_clip(Rect::new(0, 0, 10, 10));
        c.fill_rect(Rect::new(0, 0, 10, 10), Color::WHITE);
        c.reset_clip();
        c.clear(Color::WHITE);
        assert_eq!(px.iter().filter(|p| **p != 0).count(), 9);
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
