//! Editable document: a base bitmap plus vector marks (ink strokes, shapes, text, numbered steps,
//! mosaics and redaction boxes), with undo/redo.

use std::f32::consts::PI;

use kirie_core::raster::{multiply, over, scale, seg_dist, Mask};
use kirie_core::{Color, Image, Rect};

use crate::textmark::{rect_distance, Step, TextMark};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InkKind {
    Pen,
    Highlighter,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub kind: InkKind,
    pub color: Color,
    /// Width in image pixels.
    pub width: f32,
    /// Points in image coordinates.
    pub points: Vec<(f32, f32)>,
}

/// Integer bounds of a set of points, padded for a line of `width`.
fn points_bounds(pts: impl IntoIterator<Item = (f32, f32)>, width: f32) -> Rect {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut any = false;
    for (x, y) in pts {
        any = true;
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if !any {
        return Rect::default();
    }
    let pad = (width / 2.0).ceil() as i32 + 2;
    Rect::from_ltrb(x0.floor() as i32, y0.floor() as i32, x1.ceil() as i32, y1.ceil() as i32).inflate(pad)
}

impl Stroke {
    pub fn bounds(&self) -> Rect {
        points_bounds(self.points.iter().copied(), self.width)
    }

    /// Adds the segment `a -> b` of this stroke to a mask.
    pub fn segment_into(&self, m: &mut Mask, a: (f32, f32), b: (f32, f32)) -> Rect {
        match self.kind {
            InkKind::Pen => m.capsule(a.0, a.1, b.0, b.1, self.width / 2.0),
            InkKind::Highlighter => m.chisel(a.0, a.1, b.0, b.1, self.width / 6.0, self.width / 2.0),
        }
    }

    /// Rasterizes the full stroke into a mask covering its bounds (clamped to `limit`).
    pub fn mask(&self, limit: Rect) -> Mask {
        let r = self.bounds().intersect(&limit);
        let mut m = Mask::new(r);
        if r.is_empty() {
            return m;
        }
        if self.points.len() == 1 {
            let p = self.points[0];
            self.segment_into(&mut m, p, p);
        }
        for w in self.points.windows(2) {
            self.segment_into(&mut m, w[0], w[1]);
        }
        m
    }

    /// Minimum distance from a point to the stroke centre line.
    pub fn distance(&self, x: f32, y: f32) -> f32 {
        if self.points.len() == 1 {
            let p = self.points[0];
            return ((p.0 - x).powi(2) + (p.1 - y).powi(2)).sqrt();
        }
        self.points.windows(2).map(|w| seg_dist(x, y, w[0].0, w[0].1, w[1].0, w[1].1)).fold(f32::MAX, f32::min)
    }
}

// --- Shapes ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    Line,
    Arrow,
    Rect,
    Ellipse,
}

impl ShapeKind {
    /// Order of the shape picker.
    pub const ALL: [ShapeKind; 4] = [ShapeKind::Rect, ShapeKind::Ellipse, ShapeKind::Line, ShapeKind::Arrow];
}

/// A shape dragged from `a` to `b` (image coordinates).
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    /// Outline colour.
    pub color: Color,
    /// Interior colour of rectangles and ellipses (`None`: not filled).
    pub fill: Option<Color>,
    /// Outline width in image pixels.
    pub width: f32,
    pub a: (f32, f32),
    pub b: (f32, f32),
}

/// Applies the Shift constraint: lines and arrows snap to multiples of 45°, rectangles and
/// ellipses become squares and circles. Returns the adjusted end point.
pub fn constrain(kind: ShapeKind, a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    match kind {
        ShapeKind::Line | ShapeKind::Arrow => {
            let len = (dx * dx + dy * dy).sqrt();
            if len == 0.0 {
                return b;
            }
            let step = PI / 4.0;
            let ang = (dy.atan2(dx) / step).round() * step;
            (a.0 + len * ang.cos(), a.1 + len * ang.sin())
        }
        ShapeKind::Rect | ShapeKind::Ellipse => {
            let side = dx.abs().max(dy.abs());
            let sx = if dx < 0.0 { -1.0 } else { 1.0 };
            let sy = if dy < 0.0 { -1.0 } else { 1.0 };
            (a.0 + side * sx, a.1 + side * sy)
        }
    }
}

/// Arrow geometry: the point where the shaft ends and the head triangle `[tip, left, right]`.
pub fn arrow_geometry(a: (f32, f32), b: (f32, f32), width: f32) -> ((f32, f32), [(f32, f32); 3]) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-3 {
        return (b, [b, b, b]);
    }
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy, ux);
    let mut hl = (width * 3.0).max(10.0);
    if hl > len * 0.6 {
        hl = len * 0.6;
    }
    let hw = hl * 0.55;
    let base = (b.0 - ux * hl, b.1 - uy * hl);
    let left = (base.0 + nx * hw, base.1 + ny * hw);
    let right = (base.0 - nx * hw, base.1 - ny * hw);
    (base, [b, left, right])
}

/// Points of an axis-aligned ellipse inscribed in the box spanned by `a` and `b`.
pub fn ellipse_points(a: (f32, f32), b: (f32, f32)) -> Vec<(f32, f32)> {
    let (cx, cy) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let (rx, ry) = ((b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0);
    // Ramanujan's approximation of the perimeter decides the number of segments.
    let h = if rx + ry > 0.0 { ((rx - ry) / (rx + ry)).powi(2) } else { 0.0 };
    let perim = PI * (rx + ry) * (1.0 + 3.0 * h / (10.0 + (4.0 - 3.0 * h).sqrt()));
    let n = ((perim / 3.0).ceil() as usize).clamp(24, 720);
    (0..n)
        .map(|i| {
            let t = i as f32 / n as f32 * 2.0 * PI;
            (cx + rx * t.cos(), cy + ry * t.sin())
        })
        .collect()
}

/// Approximate signed distance to an axis-aligned ellipse (negative inside).
fn ellipse_sd(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let (u, v) = ((x - cx) / rx, (y - cy) / ry);
    let f = u * u + v * v - 1.0;
    let g = 2.0 * ((u / rx).powi(2) + (v / ry).powi(2)).sqrt();
    if g > 1e-6 {
        f / g
    } else {
        -rx.min(ry)
    }
}

/// Signed distance to a triangle (negative inside).
fn sd_triangle(x: f32, y: f32, t: &[(f32, f32); 3]) -> f32 {
    let d = (0..3)
        .map(|i| {
            let (p, q) = (t[i], t[(i + 1) % 3]);
            seg_dist(x, y, p.0, p.1, q.0, q.1)
        })
        .fold(f32::MAX, f32::min);
    let side = |p: (f32, f32), q: (f32, f32)| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
    let (s0, s1, s2) = (side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0]));
    let inside = (s0 >= 0.0 && s1 >= 0.0 && s2 >= 0.0) || (s0 <= 0.0 && s1 <= 0.0 && s2 <= 0.0);
    if inside {
        -d
    } else {
        d
    }
}

impl Shape {
    /// Centre-line paths of the outline; the flag says whether the path is closed.
    pub fn paths(&self) -> Vec<(Vec<(f32, f32)>, bool)> {
        let (a, b) = (self.a, self.b);
        match self.kind {
            ShapeKind::Line => vec![(vec![a, b], false)],
            ShapeKind::Arrow => {
                let (end, _) = arrow_geometry(a, b, self.width);
                vec![(vec![a, end], false)]
            }
            ShapeKind::Rect => vec![(vec![a, (b.0, a.1), b, (a.0, b.1)], true)],
            ShapeKind::Ellipse => vec![(ellipse_points(a, b), true)],
        }
    }

    /// Filled arrow head, if any.
    pub fn head(&self) -> Option<[(f32, f32); 3]> {
        match self.kind {
            ShapeKind::Arrow => Some(arrow_geometry(self.a, self.b, self.width).1),
            _ => None,
        }
    }

    /// `true` when the shape is too small to be worth keeping.
    pub fn is_degenerate(&self) -> bool {
        let (dx, dy) = ((self.b.0 - self.a.0).abs(), (self.b.1 - self.a.1).abs());
        match self.kind {
            ShapeKind::Line | ShapeKind::Arrow => dx.max(dy) < 2.0,
            ShapeKind::Rect | ShapeKind::Ellipse => dx < 2.0 && dy < 2.0,
        }
    }

    pub fn bounds(&self) -> Rect {
        let mut pts = vec![self.a, self.b];
        if let Some(h) = self.head() {
            pts.extend_from_slice(&h);
        }
        points_bounds(pts, self.width)
    }

    fn box_corners(&self) -> (f32, f32, f32, f32) {
        let (x0, y0) = (self.a.0.min(self.b.0), self.a.1.min(self.b.1));
        let (x1, y1) = (self.a.0.max(self.b.0), self.a.1.max(self.b.1));
        (x0, y0, x1, y1)
    }

    /// Interior fill (rectangles and ellipses with a fill colour).
    fn fill_mask(&self, limit: Rect) -> Option<(Mask, Color)> {
        let color = self.fill?;
        let (x0, y0, x1, y1) = self.box_corners();
        let r = points_bounds([(x0, y0), (x1, y1)], 0.0).intersect(&limit);
        let mut m = Mask::new(r);
        match self.kind {
            ShapeKind::Rect => {
                m.fill_round_rect(x0, y0, x1 - x0, y1 - y0, 0.0);
            }
            ShapeKind::Ellipse => {
                let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
                if rx > 0.0 && ry > 0.0 {
                    m.apply(r, |px, py| (0.5 - ellipse_sd(px, py, cx, cy, rx, ry)).clamp(0.0, 1.0));
                }
            }
            ShapeKind::Line | ShapeKind::Arrow => return None,
        }
        Some((m, color))
    }

    /// `true` if a point lies inside a filled rectangle or ellipse.
    fn inside_fill(&self, x: f32, y: f32) -> bool {
        if self.fill.is_none() {
            return false;
        }
        let (x0, y0, x1, y1) = self.box_corners();
        match self.kind {
            ShapeKind::Rect => x >= x0 && x <= x1 && y >= y0 && y <= y1,
            ShapeKind::Ellipse => {
                let (rx, ry) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
                if rx <= 0.0 || ry <= 0.0 {
                    return false;
                }
                let (u, v) = ((x - (x0 + x1) / 2.0) / rx, (y - (y0 + y1) / 2.0) / ry);
                u * u + v * v <= 1.0
            }
            ShapeKind::Line | ShapeKind::Arrow => false,
        }
    }

    /// Outline (and arrow head) coverage.
    pub fn mask(&self, limit: Rect) -> Mask {
        let r = self.bounds().intersect(&limit);
        let mut m = Mask::new(r);
        if r.is_empty() {
            return m;
        }
        let rad = self.width / 2.0;
        for (pts, closed) in self.paths() {
            m.polyline(&pts, rad, closed);
        }
        if let Some(t) = self.head() {
            let bb = points_bounds(t, 2.0);
            m.apply(bb, |px, py| (0.5 - sd_triangle(px, py, &t)).clamp(0.0, 1.0));
        }
        m
    }

    /// Minimum distance from a point to the drawn shape (0 inside a filled interior).
    pub fn distance(&self, x: f32, y: f32) -> f32 {
        if self.inside_fill(x, y) {
            return 0.0;
        }
        let mut d = f32::MAX;
        for (pts, closed) in self.paths() {
            for w in pts.windows(2) {
                d = d.min(seg_dist(x, y, w[0].0, w[0].1, w[1].0, w[1].1));
            }
            if closed && pts.len() > 2 {
                let (p, q) = (pts[pts.len() - 1], pts[0]);
                d = d.min(seg_dist(x, y, p.0, p.1, q.0, q.1));
            }
        }
        if let Some(t) = self.head() {
            d = d.min(sd_triangle(x, y, &t).max(0.0));
        }
        d
    }
}

// --- Document items ----------------------------------------------------------------------------

/// Anything drawn on top of the base image.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Ink(Stroke),
    Shape(Shape),
    /// Opaque black box hiding part of the image.
    Redact(Rect),
    Text(TextMark),
    Step(Step),
    /// Pixelates whatever lies below it: the image and the items added before.
    Mosaic(Rect),
}

/// One coverage mask composited with a blend mode and colour.
pub type Layer = (Mask, InkKind, Color);

impl Shape {
    /// Layers that draw this shape: the fill (if any) under the outline.
    pub fn layers(&self, limit: Rect) -> Vec<Layer> {
        let mut v = Vec::with_capacity(2);
        if let Some((m, c)) = self.fill_mask(limit) {
            v.push((m, InkKind::Pen, c));
        }
        v.push((self.mask(limit), InkKind::Pen, self.color));
        v
    }
}

impl Item {
    /// Everything the item may paint.
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Ink(s) => s.bounds(),
            Item::Shape(s) => s.bounds(),
            Item::Redact(r) | Item::Mosaic(r) => *r,
            Item::Text(t) => t.bounds(),
            Item::Step(s) => s.bounds(),
        }
    }

    /// Layers that draw this item, bottom first (clamped to `limit`). A mosaic has none: it
    /// depends on the pixels below, see [`paint_item`].
    pub fn layers(&self, limit: Rect) -> Vec<Layer> {
        match self {
            Item::Ink(s) => vec![(s.mask(limit), s.kind, s.color)],
            Item::Shape(s) => s.layers(limit),
            Item::Redact(r) => {
                let mut m = Mask::new(r.intersect(&limit));
                m.data.fill(255);
                vec![(m, InkKind::Pen, Color::BLACK)]
            }
            Item::Text(t) => t.layers(limit),
            Item::Step(s) => s.layers(limit),
            Item::Mosaic(_) => Vec::new(),
        }
    }

    /// `true` if the eraser at `(x, y)` with `radius` touches this item. Redactions are never
    /// erased by accident; they are removed with undo or "remove all redactions".
    pub fn hit(&self, x: f32, y: f32, radius: f32) -> bool {
        match self {
            Item::Ink(s) => s.distance(x, y) <= radius + s.width / 2.0,
            Item::Shape(s) => s.distance(x, y) <= radius + s.width / 2.0,
            Item::Redact(_) => false,
            Item::Text(t) => t.distance(x, y) <= radius,
            Item::Step(s) => s.distance(x, y) <= radius,
            Item::Mosaic(r) => rect_distance(*r, x, y) <= radius,
        }
    }

    pub fn is_redaction(&self) -> bool {
        matches!(self, Item::Redact(_))
    }
}

/// Draws one item into `px` (an image-sized buffer that already holds everything below it),
/// restricted to `limit`. A mosaic must lie completely inside `limit` or outside of it.
pub fn paint_item(px: &mut [u32], width: u32, limit: Rect, it: &Item) {
    match it {
        Item::Mosaic(r) => pixelate(px, width, r.intersect(&limit)),
        _ => blend_layers(px, width, &it.layers(limit)),
    }
}

/// Side of the mosaic cells: coarse enough to leave text unreadable in small areas, without
/// turning large ones into a few flat blocks.
fn mosaic_cell(r: Rect) -> i32 {
    (r.w.min(r.h) / 3).clamp(12, 48)
}

/// Average of the visible pixels of `r`, as `[b, g, r, a]` sums divided by their count.
fn average(px: &[u32], width: u32, r: Rect) -> [u32; 4] {
    let mut sum = [0u64; 4];
    let mut n = 0u64;
    for y in r.y..r.bottom() {
        let row = y as usize * width as usize;
        for &p in &px[row + r.x as usize..row + r.right() as usize] {
            if p >> 24 == 0 {
                continue;
            }
            for (i, s) in sum.iter_mut().enumerate() {
                *s += ((p >> (8 * i)) & 0xFF) as u64;
            }
            n += 1;
        }
    }
    sum.map(|s| ((s + n / 2) / n.max(1)) as u32)
}

/// Replaces `r` with flat cells. Each cell also takes in a third of the average of the whole
/// area, so its colour says less about what was there. Transparent pixels stay transparent.
fn pixelate(px: &mut [u32], width: u32, r: Rect) {
    if r.is_empty() {
        return;
    }
    let cell = mosaic_cell(r);
    let all = average(px, width, r);
    for y in (r.y..r.bottom()).step_by(cell as usize) {
        for x in (r.x..r.right()).step_by(cell as usize) {
            let c = Rect::new(x, y, cell, cell).intersect(&r);
            let own = average(px, width, c);
            let flat = (0..4).fold(0u32, |acc, i| acc | (((own[i] * 2 + all[i]) / 3) << (8 * i)));
            for cy in c.y..c.bottom() {
                let row = cy as usize * width as usize;
                for p in &mut px[row + c.x as usize..row + c.right() as usize] {
                    if *p >> 24 != 0 {
                        *p = flat;
                    }
                }
            }
        }
    }
}

/// Redraws `area` of `out` from the base image and the items (all but `skip`). Mosaics the area
/// touches are redrawn whole, since their cells depend on everything below them. Returns the
/// area actually redrawn.
fn paint_area(base: &Image, items: &[Item], skip: Option<usize>, out: &mut [u32], area: Rect) -> Rect {
    let full = base.rect();
    let mut r = area.intersect(&full);
    if r.is_empty() {
        return r;
    }
    loop {
        let mut grown = r;
        for it in items {
            if let Item::Mosaic(m) = it {
                if !m.intersect(&r).is_empty() {
                    grown = grown.union(&m.intersect(&full));
                }
            }
        }
        if grown == r {
            break;
        }
        r = grown;
    }
    let w = base.width as usize;
    for y in r.y..r.bottom() {
        let row = y as usize * w;
        let (a, b) = (row + r.x as usize, row + r.right() as usize);
        out[a..b].copy_from_slice(&base.pixels[a..b]);
    }
    for (i, it) in items.iter().enumerate() {
        if skip != Some(i) && !it.bounds().intersect(&r).is_empty() {
            paint_item(out, base.width, r, it);
        }
    }
    r
}

/// Union of the bounds of some items.
fn bounds_of<'a>(items: impl IntoIterator<Item = &'a Item>) -> Rect {
    items.into_iter().fold(Rect::default(), |acc, it| acc.union(&it.bounds()))
}

/// Blends layers in place into `px` (an image-sized buffer).
fn blend_layers(px: &mut [u32], width: u32, layers: &[Layer]) {
    for (m, kind, color) in layers {
        let r = m.rect;
        if r.is_empty() {
            continue;
        }
        let src = color.with_alpha(255).premul();
        for y in r.y..r.bottom() {
            let row = (y as u32 * width) as usize;
            let mrow = ((y - r.y) * r.w) as usize;
            for x in r.x..r.right() {
                let c = m.data[mrow + (x - r.x) as usize] as u32;
                if c == 0 {
                    continue;
                }
                let i = row + x as usize;
                px[i] = match kind {
                    InkKind::Pen => over(px[i], if c == 255 { src } else { scale(src, c) }),
                    InkKind::Highlighter => {
                        let b = px[i];
                        if b >> 24 == 0 {
                            b
                        } else {
                            multiply(b | 0xFF00_0000, *color, c) & (b | 0x00FF_FFFF)
                        }
                    }
                };
            }
        }
    }
}

/// Blends ink through a mask into `px` (an image-sized buffer), restricted to `area`.
pub fn blend_ink(px: &mut [u32], width: u32, base: &[u32], m: &Mask, area: Rect, kind: InkKind, color: Color) {
    let r = area.intersect(&m.rect);
    if r.is_empty() {
        return;
    }
    let src = color.with_alpha(255).premul();
    for y in r.y..r.bottom() {
        let row = (y as u32 * width) as usize;
        let mrow = ((y - m.rect.y) * m.rect.w) as usize;
        for x in r.x..r.right() {
            let i = row + x as usize;
            let c = m.data[mrow + (x - m.rect.x) as usize] as u32;
            if c == 0 {
                px[i] = base[i];
                continue;
            }
            px[i] = match kind {
                InkKind::Pen => over(base[i], if c == 255 { src } else { scale(src, c) }),
                InkKind::Highlighter => {
                    let b = base[i];
                    // Multiply onto an opaque backdrop; keep transparent areas transparent.
                    if b >> 24 == 0 {
                        b
                    } else {
                        multiply(b | 0xFF00_0000, color, c) & (b | 0x00FF_FFFF)
                    }
                }
            };
        }
    }
}

/// One reversible change. Applying an edit returns its inverse.
#[derive(Clone, Debug)]
pub enum Edit {
    Push(Item),
    Pop,
    Remove(Vec<usize>),
    Insert(Vec<(usize, Item)>),
    Replace(usize, Item),
    SetState { base: Option<Image>, items: Vec<Item> },
}

pub struct Document {
    pub base: Image,
    pub items: Vec<Item>,
    /// `base` with every item applied.
    pub committed: Vec<u32>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    pub version: u64,
    pub saved_version: u64,
    /// Changes whenever the base image does (crops, and undoing them).
    base_version: u64,
    /// Area of `committed` that changed since [`Document::take_dirty`].
    dirty_area: Rect,
}

impl Document {
    pub fn new(base: Image) -> Self {
        let committed = base.pixels.clone();
        let dirty_area = base.rect();
        Document {
            base,
            items: Vec::new(),
            committed,
            undo: Vec::new(),
            redo: Vec::new(),
            version: 0,
            saved_version: 0,
            base_version: 0,
            dirty_area,
        }
    }

    pub fn width(&self) -> u32 {
        self.base.width
    }

    pub fn height(&self) -> u32 {
        self.base.height
    }

    pub fn rect(&self) -> Rect {
        self.base.rect()
    }

    pub fn dirty(&self) -> bool {
        self.version != self.saved_version
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Flattened result (base + every item).
    pub fn flatten(&self) -> Image {
        Image { width: self.base.width, height: self.base.height, pixels: self.committed.clone() }
    }

    /// Identifies the base image within this document.
    pub fn base_version(&self) -> u64 {
        self.base_version
    }

    /// Area of `committed` that changed since the last call.
    pub fn take_dirty(&mut self) -> Rect {
        std::mem::take(&mut self.dirty_area).intersect(&self.rect())
    }

    /// Reports `r` as changed too (a preview was drawn over it on the display surface).
    pub fn touch(&mut self, r: Rect) {
        self.dirty_area = self.dirty_area.union(&r);
    }

    /// Redraws an area of `committed`.
    fn redraw(&mut self, area: Rect) {
        let r = paint_area(&self.base, &self.items, None, &mut self.committed, area);
        self.touch(r);
    }

    /// Bakes one item into `committed` (fast path after drawing).
    fn bake(&mut self, it: &Item) {
        let limit = self.rect();
        paint_item(&mut self.committed, self.base.width, limit, it);
        self.touch(it.bounds());
    }

    /// The flattened pixels as if item `i` were not there.
    pub fn without(&self, i: usize) -> Vec<u32> {
        let mut px = self.committed.clone();
        if let Some(it) = self.items.get(i) {
            paint_area(&self.base, &self.items, Some(i), &mut px, it.bounds());
        }
        px
    }

    fn apply(&mut self, e: Edit) -> Edit {
        self.version += 1;
        match e {
            Edit::Push(it) => {
                self.bake(&it);
                self.items.push(it);
                Edit::Pop
            }
            Edit::Pop => match self.items.pop() {
                Some(it) => {
                    self.redraw(it.bounds());
                    Edit::Push(it)
                }
                None => Edit::Pop,
            },
            Edit::Remove(mut idx) => {
                idx.sort_unstable();
                idx.dedup();
                let mut removed = Vec::new();
                for &i in idx.iter().rev() {
                    if i < self.items.len() {
                        removed.push((i, self.items.remove(i)));
                    }
                }
                removed.reverse();
                self.redraw(bounds_of(removed.iter().map(|(_, it)| it)));
                Edit::Insert(removed)
            }
            Edit::Insert(items) => {
                let mut idx = Vec::new();
                let area = bounds_of(items.iter().map(|(_, it)| it));
                for (i, it) in items {
                    let i = i.min(self.items.len());
                    self.items.insert(i, it);
                    idx.push(i);
                }
                self.redraw(area);
                Edit::Remove(idx)
            }
            Edit::Replace(i, it) => match self.items.get_mut(i) {
                Some(slot) => {
                    let area = it.bounds();
                    let old = std::mem::replace(slot, it);
                    self.redraw(area.union(&old.bounds()));
                    Edit::Replace(i, old)
                }
                // Nothing to replace, and nothing to undo.
                None => Edit::Remove(Vec::new()),
            },
            Edit::SetState { base, items } => {
                let old_items = std::mem::replace(&mut self.items, items);
                let mut area = bounds_of(old_items.iter().chain(&self.items));
                let old_base = base.map(|b| std::mem::replace(&mut self.base, b));
                if old_base.is_some() {
                    self.base_version += 1;
                    self.committed.clear();
                    self.committed.extend_from_slice(&self.base.pixels);
                    area = self.rect();
                }
                self.redraw(area);
                Edit::SetState { base: old_base, items: old_items }
            }
        }
    }

    /// Applies a user edit (clears redo).
    pub fn edit(&mut self, e: Edit) {
        let inv = self.apply(e);
        self.undo.push(inv);
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(e) => {
                let inv = self.apply(e);
                self.redo.push(inv);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(e) => {
                let inv = self.apply(e);
                self.undo.push(inv);
                true
            }
            None => false,
        }
    }

    /// Erasable items within `radius` image pixels of a point.
    pub fn items_near(&self, x: f32, y: f32, radius: f32) -> Vec<usize> {
        self.items.iter().enumerate().filter(|(_, it)| it.hit(x, y, radius)).map(|(i, _)| i).collect()
    }

    /// Rectangles of every redaction box.
    pub fn redactions(&self) -> Vec<Rect> {
        self.items
            .iter()
            .filter_map(|it| match it {
                Item::Redact(r) => Some(*r),
                _ => None,
            })
            .collect()
    }

    /// Areas whose contents are hidden: redaction boxes and mosaics.
    pub fn hidden_areas(&self) -> Vec<Rect> {
        self.items
            .iter()
            .filter_map(|it| match it {
                Item::Redact(r) | Item::Mosaic(r) => Some(*r),
                _ => None,
            })
            .collect()
    }

    /// Number of the next step: the first one not on the image, so undoing or erasing a step
    /// gives its number back.
    pub fn next_step(&self) -> u32 {
        let used = |n: u32| self.items.iter().any(|it| matches!(it, Item::Step(s) if s.n == n));
        (1..=self.items.len() as u32).find(|n| !used(*n)).unwrap_or(self.items.len() as u32 + 1)
    }

    /// Topmost text at a point: its index and a copy.
    pub fn text_at(&self, x: f32, y: f32) -> Option<(usize, TextMark)> {
        self.items.iter().enumerate().rev().find_map(|(i, it)| match it {
            Item::Text(t) if t.distance(x, y) <= 0.0 => Some((i, t.clone())),
            _ => None,
        })
    }

    /// Adds redaction boxes as one undoable edit. Returns how many were added.
    pub fn add_redactions(&mut self, rects: &[Rect]) -> usize {
        let limit = self.rect();
        let n = self.items.len();
        let items: Vec<(usize, Item)> = rects
            .iter()
            .map(|r| r.intersect(&limit))
            .filter(|r| !r.is_empty())
            .enumerate()
            .map(|(i, r)| (n + i, Item::Redact(r)))
            .collect();
        let count = items.len();
        if count > 0 {
            self.edit(Edit::Insert(items));
        }
        count
    }

    /// Removes every redaction box as one undoable edit.
    pub fn remove_redactions(&mut self) -> bool {
        let idx: Vec<usize> =
            self.items.iter().enumerate().filter(|(_, it)| it.is_redaction()).map(|(i, _)| i).collect();
        if idx.is_empty() {
            return false;
        }
        self.edit(Edit::Remove(idx));
        true
    }

    /// Crops to `r` (image coordinates), baking every item into the new base.
    pub fn crop(&mut self, r: Rect) {
        let r = r.intersect(&self.rect());
        if r.is_empty() || r == self.rect() {
            return;
        }
        let cropped = self.flatten().crop(r);
        self.edit(Edit::SetState { base: Some(cropped), items: Vec::new() });
    }

    /// Removes every mark; redactions stay.
    pub fn clear_ink(&mut self) {
        if self.items.iter().any(|it| !it.is_redaction()) {
            let keep: Vec<Item> = self.items.iter().filter(|it| it.is_redaction()).cloned().collect();
            self.edit(Edit::SetState { base: None, items: keep });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        Document::new(Image::filled(40, 30, Color::WHITE))
    }

    fn stroke() -> Item {
        Item::Ink(Stroke {
            kind: InkKind::Pen,
            color: Color::BLACK,
            width: 4.0,
            points: vec![(5.0, 5.0), (30.0, 20.0)],
        })
    }

    fn shape(kind: ShapeKind, a: (f32, f32), b: (f32, f32)) -> Shape {
        Shape { kind, color: Color::hex(0xE81224), fill: None, width: 2.0, a, b }
    }

    fn close(p: (f32, f32), q: (f32, f32)) -> bool {
        (p.0 - q.0).abs() < 1e-3 && (p.1 - q.1).abs() < 1e-3
    }

    #[test]
    fn draw_undo_redo() {
        let mut d = doc();
        d.edit(Edit::Push(stroke()));
        assert_ne!(d.committed, d.base.pixels);
        assert!(d.undo());
        assert_eq!(d.committed, d.base.pixels);
        assert!(d.redo());
        assert_eq!(d.items.len(), 1);
    }

    #[test]
    fn erase_and_restore() {
        let mut d = doc();
        d.edit(Edit::Push(stroke()));
        let near = d.items_near(17.0, 12.0, 2.0);
        assert_eq!(near, vec![0]);
        d.edit(Edit::Remove(near));
        assert!(d.items.is_empty());
        d.undo();
        assert_eq!(d.items.len(), 1);
    }

    #[test]
    fn crop_bakes_ink() {
        let mut d = doc();
        d.edit(Edit::Push(stroke()));
        d.crop(Rect::new(0, 0, 20, 10));
        assert_eq!((d.width(), d.height()), (20, 10));
        assert!(d.items.is_empty());
        d.undo();
        assert_eq!((d.width(), d.height()), (40, 30));
        assert_eq!(d.items.len(), 1);
    }

    #[test]
    fn constrain_lines_to_45_degrees() {
        let b = constrain(ShapeKind::Line, (0.0, 0.0), (10.0, 1.0));
        assert!(b.1.abs() < 1e-3 && b.0 > 10.0);
        let b = constrain(ShapeKind::Arrow, (0.0, 0.0), (10.0, 9.0));
        assert!((b.0 - b.1).abs() < 1e-3);
        let b = constrain(ShapeKind::Line, (5.0, 5.0), (5.5, -20.0));
        assert!((b.0 - 5.0).abs() < 1e-3 && b.1 < 0.0);
        // Length is preserved.
        let len = (b.0 - 5.0).hypot(b.1 - 5.0);
        assert!((len - 0.5f32.hypot(25.0)).abs() < 1e-3);
    }

    #[test]
    fn constrain_boxes_to_squares() {
        assert!(close(constrain(ShapeKind::Rect, (0.0, 0.0), (10.0, -4.0)), (10.0, -10.0)));
        assert!(close(constrain(ShapeKind::Ellipse, (2.0, 2.0), (-1.0, 8.0)), (-4.0, 8.0)));
        assert!(close(constrain(ShapeKind::Rect, (0.0, 0.0), (0.0, 0.0)), (0.0, 0.0)));
    }

    #[test]
    fn arrow_head_points_at_end() {
        let (end, t) = arrow_geometry((0.0, 0.0), (100.0, 0.0), 4.0);
        assert!(close(t[0], (100.0, 0.0)));
        assert!(end.0 < 100.0 && end.1.abs() < 1e-3);
        // Barbs sit symmetrically on both sides of the shaft.
        assert!((t[1].1 + t[2].1).abs() < 1e-3 && (t[1].0 - t[2].0).abs() < 1e-3);
        // Short arrows keep a head shorter than the arrow itself.
        let (end, _) = arrow_geometry((0.0, 0.0), (5.0, 0.0), 4.0);
        assert!(end.0 > 0.0);
    }

    #[test]
    fn ellipse_points_lie_on_ellipse() {
        let pts = ellipse_points((0.0, 0.0), (40.0, 20.0));
        assert!(pts.len() >= 24);
        for (x, y) in pts {
            let v = ((x - 20.0) / 20.0).powi(2) + ((y - 10.0) / 10.0).powi(2);
            assert!((v - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn shape_distance_and_degenerate() {
        let r = shape(ShapeKind::Rect, (10.0, 10.0), (30.0, 20.0));
        assert!(r.distance(20.0, 10.0) < 1e-3);
        assert!((r.distance(20.0, 15.0) - 5.0).abs() < 1e-3);
        let a = shape(ShapeKind::Arrow, (0.0, 0.0), (50.0, 0.0));
        assert!(a.distance(49.0, 0.0) < 1e-3);
        assert!(shape(ShapeKind::Line, (1.0, 1.0), (1.5, 1.0)).is_degenerate());
        assert!(!shape(ShapeKind::Rect, (1.0, 1.0), (1.5, 9.0)).is_degenerate());
    }

    #[test]
    fn shapes_draw_undo_and_erase() {
        let mut d = doc();
        d.edit(Edit::Push(Item::Shape(shape(ShapeKind::Ellipse, (5.0, 5.0), (35.0, 25.0)))));
        assert_ne!(d.committed, d.base.pixels);
        // Ellipse outline is hit; its empty centre is not.
        assert_eq!(d.items_near(20.0, 5.0, 1.0), vec![0]);
        assert!(d.items_near(20.0, 15.0, 1.0).is_empty());
        d.undo();
        assert_eq!(d.committed, d.base.pixels);
    }

    #[test]
    fn filled_shapes_paint_interior_and_hit_inside() {
        let mut d = doc();
        let mut s = shape(ShapeKind::Rect, (5.0, 5.0), (35.0, 25.0));
        s.fill = Some(Color::hex(0x0050E6));
        d.edit(Edit::Push(Item::Shape(s.clone())));
        assert_eq!(d.committed[(15 * 40 + 20) as usize], Color::hex(0x0050E6).premul());
        assert_eq!(d.items_near(20.0, 15.0, 1.0), vec![0]);
        s.kind = ShapeKind::Ellipse;
        assert!(s.distance(20.0, 15.0) < 1e-3);
        assert!(s.distance(6.0, 6.0) > 1.0);
        // Lines ignore the fill colour.
        s.kind = ShapeKind::Line;
        assert_eq!(Item::Shape(s).layers(Rect::new(0, 0, 40, 30)).len(), 1);
    }

    #[test]
    fn redactions_are_opaque_undoable_and_not_erasable() {
        let mut d = doc();
        assert_eq!(d.add_redactions(&[Rect::new(2, 2, 6, 4), Rect::new(100, 100, 5, 5)]), 1);
        assert_eq!(d.committed[(3 * 40 + 3) as usize], 0xFF00_0000);
        assert!(d.items_near(4.0, 4.0, 3.0).is_empty());
        d.edit(Edit::Push(stroke()));
        d.clear_ink();
        assert_eq!(d.items.len(), 1);
        assert!(d.remove_redactions());
        assert!(d.items.is_empty());
        d.undo();
        assert_eq!(d.redactions(), vec![Rect::new(2, 2, 6, 4)]);
        // Saved/copied output includes the box.
        assert_eq!(d.flatten().pixels[(3 * 40 + 3) as usize], 0xFF00_0000);
    }

    fn text(s: &str) -> Item {
        let mut tr = kirie_core::text::TextRenderer::new();
        Item::Text(TextMark::new(&mut tr, s.to_string(), Color::hex(0xE81224), true, 10, (6, 6)))
    }

    #[test]
    fn mosaic_hides_what_is_below_and_undoes() {
        let mut d = doc();
        d.edit(Edit::Push(stroke()));
        let drawn = d.committed.clone();
        let area = Rect::new(4, 4, 24, 14);
        d.edit(Edit::Push(Item::Mosaic(area)));
        assert_ne!(d.committed, drawn);
        // Every cell is flat (12 px cells, anchored at the area's corner) and stays opaque.
        let at = |d: &Document, x: usize, y: usize| d.committed[y * 40 + x];
        assert_eq!(at(&d, 4, 4), at(&d, 15, 15));
        assert_eq!(at(&d, 4, 4) >> 24, 255);
        // Outside nothing changed.
        assert_eq!(at(&d, 29, 19), drawn[19 * 40 + 29]);
        assert_eq!(d.hidden_areas(), vec![area]);
        // Erasing the stroke below refreshes the mosaic: only white is left.
        d.edit(Edit::Remove(vec![0]));
        assert!(d.committed.iter().all(|p| *p == 0xFFFF_FFFF));
        d.undo();
        d.undo();
        assert_eq!(d.committed, drawn);
        // The eraser removes it.
        d.redo();
        assert_eq!(d.items_near(26.0, 6.0, 1.0), vec![1]);
    }

    #[test]
    fn mosaic_keeps_transparency() {
        let mut img = Image::filled(20, 20, Color::BLACK);
        img.pixels[0] = 0;
        let mut d = Document::new(img);
        d.edit(Edit::Push(Item::Mosaic(Rect::new(0, 0, 20, 20))));
        assert_eq!(d.committed[0], 0);
        assert_eq!(d.committed[1], 0xFF00_0000);
    }

    #[test]
    fn steps_take_the_first_free_number() {
        let mut tr = kirie_core::text::TextRenderer::new();
        let mut d = doc();
        for n in 1..=3 {
            assert_eq!(d.next_step(), n);
            d.edit(Edit::Push(Item::Step(Step::new(&mut tr, n, Color::BLACK, (n as f32 * 10.0, 10.0), 4.0))));
        }
        assert_eq!(d.next_step(), 4);
        d.undo();
        assert_eq!(d.next_step(), 3);
        d.edit(Edit::Remove(vec![0]));
        assert_eq!(d.next_step(), 1);
    }

    #[test]
    fn text_is_replaced_in_place() {
        let mut d = doc();
        d.edit(Edit::Push(text("Hi")));
        d.edit(Edit::Push(stroke()));
        let before = d.committed.clone();
        assert_eq!(d.text_at(8.0, 10.0).map(|(i, _)| i), Some(0));
        d.edit(Edit::Replace(0, text("Bye")));
        assert_ne!(d.committed, before);
        d.undo();
        assert_eq!(d.committed, before);
        // Without the text only the stroke is left.
        let mut only = doc();
        only.edit(Edit::Push(stroke()));
        assert_eq!(d.without(0), only.committed);
    }

    #[test]
    fn dirty_area_covers_changes_and_base_changes_are_counted() {
        let mut d = doc();
        assert_eq!(d.take_dirty(), d.rect());
        assert!(d.take_dirty().is_empty());
        d.edit(Edit::Push(Item::Redact(Rect::new(2, 3, 4, 5))));
        assert_eq!(d.take_dirty(), Rect::new(2, 3, 4, 5));
        d.undo();
        assert_eq!(d.take_dirty(), Rect::new(2, 3, 4, 5));
        let v = d.base_version();
        d.crop(Rect::new(0, 0, 10, 10));
        assert_ne!(d.base_version(), v);
        let v = d.base_version();
        d.undo();
        assert_ne!(d.base_version(), v);
        assert_eq!(d.take_dirty(), d.rect());
    }
}
